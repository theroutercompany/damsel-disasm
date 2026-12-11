//! The Linux collector on a real process: this test binary itself.
#![cfg(target_os = "linux")]

use damsel_observe::{
    ObserveError, ResolveError, SymbolIndex, ThreadActivity, ThreadState, module_layout,
    region_containing, resolve, snapshot,
};
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// A function with a known symbol name in this test binary.
#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn damsel_observe_test_anchor(value: u32) -> u32 {
    std::hint::black_box(value).wrapping_mul(3)
}

/// Read-only bytes with a known symbol name.
#[unsafe(no_mangle)]
pub static DAMSEL_OBSERVE_TEST_RODATA: [u8; 24] = *b"damsel observe test data";

/// Initialized, writable data with a known symbol name.
#[unsafe(no_mangle)]
pub static DAMSEL_OBSERVE_TEST_DATA: AtomicU32 = AtomicU32::new(0x5eed);

/// Zero-filled memory with a known symbol name: three pages the file
/// holds no bytes for.
#[unsafe(no_mangle)]
pub static DAMSEL_OBSERVE_TEST_ZEROED: [AtomicU8; 0x3000] = [const { AtomicU8::new(0) }; 0x3000];

fn own_executable() -> String {
    std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .expect("test binary path")
        .to_str()
        .expect("utf-8 path")
        .to_string()
}

#[test]
fn snapshot_of_this_process_lists_its_regions_and_a_parked_thread() {
    let (release, wait) = mpsc::channel::<()>();
    let parked = std::thread::Builder::new()
        .name("observe-parked".to_string())
        .spawn(move || {
            let _ = wait.recv();
        })
        .expect("thread starts");

    let pid = std::process::id();
    let deadline = Instant::now() + Duration::from_secs(20);
    let (snapshot_taken, thread) = loop {
        let taken = snapshot(pid).expect("own process is readable");
        let found = taken
            .threads
            .iter()
            .find(|thread| thread.name == "observe-parked")
            // The state and the system call are read from two files in
            // turn; wait for a snapshot in which both show the thread
            // parked.
            .filter(|thread| thread.state == ThreadState::Sleeping)
            .filter(|thread| matches!(thread.activity, ThreadActivity::InSyscall(_)))
            .cloned();
        if let Some(thread) = found {
            break (taken, thread);
        }
        assert!(
            Instant::now() < deadline,
            "the parked thread never showed up asleep in a system call: {:?}",
            taken.threads
        );
        std::thread::sleep(Duration::from_millis(20));
    };

    assert_eq!(snapshot_taken.pid, pid);
    assert_eq!(thread.state, ThreadState::Sleeping);
    assert_ne!(thread.tid, pid, "the parked thread is not the main thread");
    assert!(thread.voluntary_switches.is_some());

    // The thread waits in a system call made from mapped, executable code.
    let pc = thread.activity.program_counter().expect("blocked thread has a pc");
    let region = region_containing(&snapshot_taken.regions, pc).expect("pc is mapped");
    assert!(region.permissions.execute, "pc region: {region:?}");

    // The map holds this test binary as executable code, and a stack.
    let exe = own_executable();
    assert!(
        snapshot_taken
            .regions
            .iter()
            .any(|region| region.permissions.execute && region.file_path() == Some(exe.as_str())),
        "no executable mapping of {exe}"
    );
    assert!(
        snapshot_taken
            .regions
            .windows(2)
            .all(|pair| pair[0].end <= pair[1].start)
    );
    assert!(
        snapshot_taken.threads.windows(2).all(|pair| pair[0].tid < pair[1].tid),
        "threads are sorted by id"
    );
    assert!(snapshot_taken.threads.iter().any(|thread| thread.tid == pid));

    release.send(()).expect("thread is still waiting");
    parked.join().expect("thread ends");
}

/// Threads that map and unmap memory in this process until the guard
/// goes: stopped and joined when it drops, so that they end even when
/// the test that holds it panics.
struct MapChangers {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl MapChangers {
    fn start(count: u64) -> Self {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..count)
            .map(|seed| {
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    // Reservations over the largest size at which the
                    // allocator keeps memory: each one is a mapping made
                    // and each drop a mapping removed. The pages are
                    // never touched. Where the address space is limited
                    // or overcommit is strict a reservation can fail:
                    // it is skipped, and the thread maps and unmaps
                    // stacks only.
                    let mut held: Vec<Vec<u8>> = Vec::new();
                    let mut state = seed + 1;
                    while !stop.load(Ordering::Relaxed) {
                        state = state
                            .wrapping_mul(6364136223846793005)
                            .wrapping_add(1442695040888963407);
                        let size = (33 << 20) + ((state >> 33) as usize % (16 << 20));
                        let mut reservation = Vec::new();
                        if reservation.try_reserve_exact(size).is_ok() {
                            held.push(reservation);
                        }
                        if held.len() > 2 {
                            let at = (state >> 20) as usize % held.len();
                            held.swap_remove(at);
                        }
                        // A thread: a stack mapped, guarded and unmapped.
                        let _ = std::thread::spawn(|| {}).join();
                    }
                })
            })
            .collect();
        Self { stop, threads }
    }
}

impl Drop for MapChangers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            // A changer that panicked is not worth a second panic here.
            let _ = thread.join();
        }
    }
}

/// The kernel hands `/proc/<pid>/maps` out in pieces, and a process that
/// maps and unmaps between two of them can print a line that begins
/// inside the mapping printed before it. Threads of this process do that
/// here while its map is read. The regions must still come out in order
/// and apart: the address lookup searches them by start.
///
/// This test does not assert that the map changed under a read: that
/// depends on timing and cannot be made to happen on demand. What
/// guarantees the handling of such a map are the parser tests in
/// `procfs_parsing.rs`, which feed `read_maps` the lines such a read
/// gives. This one shows that real snapshots of a changing process keep
/// the order.
#[test]
fn a_map_that_changes_while_it_is_read_stays_in_order() {
    let changers = MapChangers::start(4);

    let pid = std::process::id();
    let mut out_of_order = Vec::new();
    for _ in 0..3000 {
        let taken = snapshot(pid).expect("snapshot of this process");
        if let Some(pair) = taken
            .regions
            .windows(2)
            .find(|pair| pair[0].end > pair[1].start)
        {
            out_of_order.push(format!(
                "{:#x}-{:#x} then {:#x}-{:#x}",
                pair[0].start, pair[0].end, pair[1].start, pair[1].end
            ));
        }
    }
    drop(changers);
    assert!(
        out_of_order.is_empty(),
        "{} of 3000 snapshots had regions out of order, the first: {}",
        out_of_order.len(),
        out_of_order[0]
    );
}

/// The changers end when the guard goes, which is also what a panic of
/// the test that holds it does (the unwind drops it). A panic is not
/// raised here: where address space is limited, the unwinder can fail
/// to start while other tests hold it.
#[test]
fn the_map_changers_end_when_their_guard_is_dropped() {
    let changers = MapChangers::start(2);
    let stop = std::sync::Arc::clone(&changers.stop);
    assert!(!stop.load(Ordering::Relaxed));
    // The two threads and this clone hold the flag.
    assert_eq!(std::sync::Arc::strong_count(&stop), 4);
    drop(changers);
    assert!(stop.load(Ordering::Relaxed));
    assert_eq!(
        std::sync::Arc::strong_count(&stop),
        1,
        "a changer still runs"
    );
}

#[test]
fn runtime_address_of_a_function_resolves_to_its_symbol_in_the_file() {
    let runtime = damsel_observe_test_anchor as extern "C" fn(u32) -> u32 as usize as u64;
    assert_eq!(damsel_observe_test_anchor(2), 6);

    let taken = snapshot(std::process::id()).expect("own process is readable");
    let region = region_containing(&taken.regions, runtime).expect("code is mapped");
    let path = region.file_path().expect("code comes from a file");
    assert_eq!(path, own_executable());

    // The real loader on the real file.
    let image = damsel_elf::load(path).expect("test binary loads");
    let layout = module_layout(&image);
    assert!(!layout.segments.is_empty());

    let location = resolve(&taken.regions, runtime, &layout).expect("resolves");
    let symbol = image
        .symbols
        .iter()
        .find(|symbol| symbol.defined && symbol.name == "damsel_observe_test_anchor")
        .expect("the anchor is in the symbol table");
    assert_eq!(location.static_address, symbol.address);
    assert_eq!(location.path, path);
    assert_eq!(runtime.wrapping_sub(location.load_bias), symbol.address);
    assert_eq!(
        image.vaddr_to_offset(location.static_address),
        Some(location.file_offset),
        "the file offset agrees with the loader's own translation"
    );

    let index = SymbolIndex::from_elf(&image);
    assert!(!index.is_empty());
    let hit = index.lookup(location.static_address).expect("symbol found");
    assert_eq!(hit.address, symbol.address);
    assert_eq!(hit.offset, 0);
    // Several names can share one address; the anchor's is among them.
    assert!(
        image
            .symbols
            .iter()
            .any(|other| other.address == hit.address && other.name == hit.name)
    );
    let inside = index.lookup(location.static_address + 1).expect("inside the function");
    assert_eq!((inside.address, inside.offset), (symbol.address, 1));
    assert_eq!(index.lookup(0), None, "address 0 is the file header, not code");
}

fn static_address_of(image: &damsel_elf::ElfImage, name: &str) -> u64 {
    image
        .symbols
        .iter()
        .find(|symbol| symbol.defined && symbol.name == name)
        .unwrap_or_else(|| panic!("{name} is in the symbol table"))
        .address
}

#[test]
fn runtime_addresses_of_data_resolve_to_their_symbols_in_the_file() {
    assert_eq!(std::hint::black_box(&DAMSEL_OBSERVE_TEST_RODATA)[0], b'd');
    assert_eq!(DAMSEL_OBSERVE_TEST_DATA.load(Ordering::Relaxed), 0x5eed);
    let objects = [
        (
            "DAMSEL_OBSERVE_TEST_RODATA",
            std::ptr::from_ref(&DAMSEL_OBSERVE_TEST_RODATA) as usize as u64,
        ),
        (
            "DAMSEL_OBSERVE_TEST_DATA",
            std::ptr::from_ref(&DAMSEL_OBSERVE_TEST_DATA) as usize as u64,
        ),
    ];

    let taken = snapshot(std::process::id()).expect("own process is readable");
    let image = damsel_elf::load(own_executable()).expect("test binary loads");
    let layout = module_layout(&image);
    let index = SymbolIndex::from_elf(&image);
    for (name, runtime) in objects {
        let expected = static_address_of(&image, name);
        let location = resolve(&taken.regions, runtime, &layout)
            .unwrap_or_else(|error| panic!("{name} at {runtime:#x}: {error}"));
        assert_eq!(location.static_address, expected, "{name}");
        assert_eq!(
            image.vaddr_to_offset(location.static_address),
            Some(location.file_offset),
            "{name}: the file offset agrees with the loader's own translation"
        );
        assert_eq!(
            index.lookup(location.static_address),
            None,
            "{name} is data, not part of a function"
        );
    }
}

#[test]
fn the_segment_table_holds_the_sizes_in_the_file() {
    assert_eq!(DAMSEL_OBSERVE_TEST_ZEROED[0x2fff].load(Ordering::Relaxed), 0);
    let image = damsel_elf::load(own_executable()).expect("test binary loads");
    let layout = module_layout(&image);
    let file_len = image.slice_bytes().len() as u64;
    let holds = |address: u64| {
        layout
            .segments
            .iter()
            .any(|segment| address >= segment.address && address - segment.address < segment.file_size)
    };

    assert!(layout.segments.iter().any(|segment| segment.executable));
    assert!(layout.segments.iter().any(|segment| !segment.executable));
    for segment in &layout.segments {
        assert!(
            segment.file_offset + segment.file_size <= file_len,
            "{segment:?} ends past the end of the file"
        );
        if segment.file_size == 0 {
            continue;
        }
        // The loader's own translation, which follows the file sizes,
        // knows the last byte and nothing after it.
        let last = segment.address + segment.file_size - 1;
        assert_eq!(
            image.vaddr_to_offset(last),
            Some(segment.file_offset + segment.file_size - 1),
            "{segment:?}"
        );
        let past = last + 1;
        if !holds(past) {
            assert_eq!(image.vaddr_to_offset(past), None, "{segment:?}");
        }
    }

    // The zero-filled block takes memory and no file bytes.
    let zeroed = static_address_of(&image, "DAMSEL_OBSERVE_TEST_ZEROED");
    assert!(!holds(zeroed + 0x1000), "zero-filled memory counted as file bytes");
    assert!(!holds(zeroed + 0x2fff), "zero-filled memory counted as file bytes");

    // And its runtime address has no static location: no answer, not a
    // wrong one.
    let taken = snapshot(std::process::id()).expect("own process is readable");
    for offset in [0x1000_usize, 0x2fff] {
        let runtime = std::ptr::from_ref(&DAMSEL_OBSERVE_TEST_ZEROED[offset]) as usize as u64;
        let result = resolve(&taken.regions, runtime, &layout);
        assert!(
            matches!(
                result,
                Err(ResolveError::NoFile { .. } | ResolveError::OutsideSegments { .. })
            ),
            "zero-filled memory at {runtime:#x}: {result:?}"
        );
    }
}

#[test]
fn a_process_that_does_not_exist_is_a_typed_error() {
    // Above the largest process id Linux can assign (4194304).
    let pid = 4_194_305;
    assert_eq!(snapshot(pid), Err(ObserveError::ProcessNotFound { pid }));
}
