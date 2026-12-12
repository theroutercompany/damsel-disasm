//! What a load costs for a bind stream that stays under the limit on the
//! number of binds: one repeat opcode that binds about a million slots of
//! one symbol, with a short and a long symbol name and with many undefined
//! symbols in the symbol table. The cases run one after the other in one
//! test, because the memory figure is for the whole process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use damsel_macho::load_bytes;

/// Counts the bytes that are allocated now and the most there have been
/// at one time since the last `reset_peak`.
struct PeakAllocator;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for PeakAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size >= layout.size() {
            let live = LIVE.fetch_add(new_size - layout.size(), Ordering::Relaxed) + new_size
                - layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        } else {
            LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: PeakAllocator = PeakAllocator;

const MIB: usize = 1 << 20;
const GUARD: Duration = Duration::from_secs(60);
/// A repeat count under the limit on binds, and as large as the limit
/// allows to within a few slots.
const BINDS: u64 = (1 << 18) - 16;

fn fixture() -> Vec<u8> {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join("lazy-got-sample");
    std::fs::read(path).expect("read fixture")
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn command(bytes: &[u8], wanted: &[u32]) -> usize {
    let mut offset = 32;
    for _ in 0..u32_at(bytes, 16) {
        if wanted.contains(&u32_at(bytes, offset)) {
            return offset;
        }
        offset += u32_at(bytes, offset + 4) as usize;
    }
    panic!("no command {wanted:x?}");
}

fn uleb(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// The fixture with a bind stream appended to the file and named by the
/// dyld info command: one symbol with a name of `name_len` bytes, bound
/// `count` times from the start of segment 0 by one repeat opcode.
fn with_repeated_bind(count: u64, name_len: usize) -> Vec<u8> {
    let mut bytes = fixture();
    let info = command(&bytes, &[0x22, 0x8000_0022]);
    let mut stream = vec![0x11, 0x40];
    stream.extend(std::iter::repeat_n(b'a', name_len));
    stream.extend([0, 0x70, 0x00, 0xc0]);
    stream.extend(uleb(count));
    stream.push(0);
    let offset = bytes.len() as u32;
    put_u32(&mut bytes, info + 16, offset);
    put_u32(&mut bytes, info + 20, stream.len() as u32);
    bytes.extend(stream);
    bytes
}

/// The fixture with `extra` undefined symbols added to its symbol table.
fn with_undefined_symbols(mut bytes: Vec<u8>, extra: usize) -> Vec<u8> {
    let symtab = command(&bytes, &[0x2]);
    let dysymtab = command(&bytes, &[0xb]);
    let (symoff, nsyms) = (u32_at(&bytes, symtab + 8), u32_at(&bytes, symtab + 12));
    let (stroff, strsize) = (u32_at(&bytes, symtab + 16), u32_at(&bytes, symtab + 20));
    let mut nlists = bytes[symoff as usize..symoff as usize + nsyms as usize * 16].to_vec();
    let mut strings = bytes[stroff as usize..(stroff + strsize) as usize].to_vec();
    for index in 0..extra {
        let name_offset = strings.len() as u32;
        strings.extend(format!("_undefined_symbol_{index}\0").bytes());
        nlists.extend(name_offset.to_le_bytes());
        nlists.extend([0x01, 0, 0x01, 0x00]); // undefined, external, library 1
        nlists.extend(0u64.to_le_bytes());
    }
    let new_symoff = bytes.len() as u32;
    bytes.extend(&nlists);
    let new_stroff = bytes.len() as u32;
    bytes.extend(&strings);
    put_u32(&mut bytes, symtab + 8, new_symoff);
    put_u32(&mut bytes, symtab + 12, nsyms + extra as u32);
    put_u32(&mut bytes, symtab + 16, new_stroff);
    put_u32(&mut bytes, symtab + 20, strings.len() as u32);
    let undefined = u32_at(&bytes, dysymtab + 28);
    put_u32(&mut bytes, dysymtab + 28, undefined + extra as u32);
    bytes
}

#[derive(Debug)]
struct Measured {
    imports: Option<usize>,
    /// The load returned an image with a load diagnostic: a table was
    /// skipped.
    skipped: bool,
    error: Option<String>,
    elapsed: Duration,
    peak: usize,
}

fn measure(bytes: Vec<u8>) -> Option<Measured> {
    PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
    let before = LIVE.load(Ordering::Relaxed);
    let started = Instant::now();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let result = load_bytes(None, bytes)
            .map(|image| (image.imports().len(), !image.diagnostics().is_empty()))
            .map_err(|error| error.to_string());
        let _ = sender.send(result);
    });
    let result = receiver.recv_timeout(GUARD).ok()?;
    let elapsed = started.elapsed();
    let peak = PEAK.load(Ordering::Relaxed).saturating_sub(before);
    Some(Measured {
        imports: result.as_ref().ok().map(|(imports, _)| *imports),
        skipped: result.as_ref().is_ok_and(|(_, skipped)| *skipped),
        error: result.err(),
        elapsed,
        peak,
    })
}

/// How many binds a file of the fixture's size can hold: one pointer-sized
/// slot each.
fn slots_in_fixture() -> u64 {
    fixture().len() as u64 / 8
}

#[test]
fn a_load_has_a_cost_bounded_by_the_size_of_the_file() {
    // (name, input, undefined symbols, whether the load is expected to
    // read every table; if not, the bind stream is skipped and named)
    let cases: Vec<(&str, Vec<u8>, usize, bool)> = vec![
        // More binds than the file has room for: the stream is skipped, and
        // quickly.
        ("8-byte name", with_repeated_bind(BINDS, 8), 0, false),
        ("100-byte name", with_repeated_bind(BINDS, 100), 0, false),
        ("1000-byte name", with_repeated_bind(BINDS, 1000), 0, false),
        (
            "8-byte name, 500 undefined symbols",
            with_undefined_symbols(with_repeated_bind(BINDS, 8), 500),
            500,
            false,
        ),
        (
            "8-byte name, 2000 undefined symbols",
            with_undefined_symbols(with_repeated_bind(BINDS, 8), 2000),
            2000,
            false,
        ),
        // As many binds as the file has room for, less a margin for the
        // appended stream: loads, with a cost that follows the file size.
        (
            "sized to the file",
            with_repeated_bind(slots_in_fixture() - 64, 8),
            0,
            true,
        ),
    ];
    let mut failures = Vec::new();
    for (name, bytes, undefined, loads) in cases {
        let Some(measured) = measure(bytes) else {
            failures.push(format!("{name}: no result within {GUARD:?}"));
            break;
        };
        eprintln!(
            "{name}: {:?} imports, error {:?}, {:?}, peak {} MiB",
            measured.imports,
            measured.error,
            measured.elapsed,
            measured.peak / MIB
        );
        if measured.imports.is_none() || measured.skipped == loads {
            failures.push(format!("{name}: expected loads={loads}: {measured:?}"));
        }
        // The work is bounded by the size of the file and by the symbol
        // table: the imports are one per slot and one per undefined symbol.
        if let Some(imports) = measured
            .imports
            .filter(|n| *n > slots_in_fixture() as usize + undefined + 64)
        {
            failures.push(format!("{name}: {imports} imports"));
        }
        if measured.peak > 200 * MIB {
            failures.push(format!("{name}: peak {} MiB", measured.peak / MIB));
        }
        if measured.elapsed > Duration::from_secs(if loads { 20 } else { 5 }) {
            failures.push(format!("{name}: {:?}", measured.elapsed));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
