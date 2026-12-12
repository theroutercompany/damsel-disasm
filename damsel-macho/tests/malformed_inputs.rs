//! Malformed Mach-O and shared-cache input must come back as a typed error.
//! A count or offset read from the file must never size an allocation,
//! trip an `expect`, or overflow arithmetic before it is validated.

use damsel_macho::{MachoError, inspect_shared_cache, load_bytes, read_codesign};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::{Path, PathBuf};

/// Records the largest single allocation request made on the current
/// thread, so a test can prove that a file-supplied count did not size an
/// allocation before it was validated.
struct PeakRequestAllocator;

thread_local! {
    static PEAK_REQUEST: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for PeakRequestAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = PEAK_REQUEST.try_with(|peak| peak.set(peak.get().max(layout.size())));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: PeakRequestAllocator = PeakRequestAllocator;

fn reset_peak_request() {
    PEAK_REQUEST.with(|peak| peak.set(0));
}

fn peak_request() -> usize {
    PEAK_REQUEST.with(Cell::get)
}

const LC_SEGMENT_64: u32 = 0x19;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const LC_MAIN: u32 = 0x8000_0028;
const LC_DYLD_CHAINED_FIXUPS: u32 = 0x8000_0034;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/bin")
        .join(name)
}

fn read_fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).expect("read fixture")
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// File offset of the first load command for which `matches` holds.
fn find_load_command(bytes: &[u8], matches: impl Fn(u32, &[u8]) -> bool) -> usize {
    let ncmds = u32_at(bytes, 16);
    let mut offset = 32;
    for _ in 0..ncmds {
        let cmd = u32_at(bytes, offset);
        let cmdsize = u32_at(bytes, offset + 4) as usize;
        if matches(cmd, &bytes[offset..offset + cmdsize]) {
            return offset;
        }
        offset += cmdsize;
    }
    panic!("load command not found in fixture");
}

fn text_segment_command(bytes: &[u8]) -> usize {
    find_load_command(bytes, |cmd, command| {
        cmd == LC_SEGMENT_64 && &command[8..15] == b"__TEXT\0"
    })
}

fn write_synthetic_cache(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("dyld_shared_cache_arm64e");
    std::fs::write(&path, text).expect("write synthetic cache");
    path
}

#[test]
fn chained_imports_count_is_bounded_and_the_table_is_skipped() {
    let mut bytes = read_fixture("arm64-symbolized");
    let command = find_load_command(&bytes, |cmd, _| cmd == LC_DYLD_CHAINED_FIXUPS);
    let header = u32_at(&bytes, command + 8) as usize;
    let file_len = bytes.len();

    // More imports than the whole file could hold, but small enough that
    // an eager allocation from the count does not take the process down.
    put_u32(&mut bytes, header + 16, 1_000_000);
    reset_peak_request();
    let result = load_bytes(Some("chained-imports".to_string()), bytes.clone());
    let peak = peak_request();
    assert!(
        result
            .as_ref()
            .is_ok_and(|image| image.diagnostics().len() == 1
                && image.diagnostics()[0].table == damsel_core::LoadTable::ChainedFixups),
        "expected a skipped chained fixups table, got {result:?}"
    );
    assert!(
        peak <= 4 * file_len,
        "a single allocation of {peak} bytes was sized from the import count \
         (file is {file_len} bytes)"
    );

    put_u32(&mut bytes, header + 16, u32::MAX);
    let result = load_bytes(Some("chained-imports".to_string()), bytes);
    assert!(
        result
            .as_ref()
            .is_ok_and(|image| image.diagnostics().len() == 1
                && image.diagnostics()[0].table == damsel_core::LoadTable::ChainedFixups),
        "expected a skipped chained fixups table, got {result:?}"
    );
}

#[test]
fn synthetic_cache_image_count_is_bounded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let header = "SYNTHETIC_DYLD_CACHE\nscenario=bounds\narch=arm64\nuuid=u\n";

    let images = write_synthetic_cache(
        dir.path(),
        &format!("{header}images=18446744073709551615\n"),
    );
    let result = inspect_shared_cache(&images).map(|_| ());
    assert!(
        matches!(result, Err(MachoError::MalformedSharedCache(_))),
        "images count: expected MalformedSharedCache, got {result:?}"
    );
}

#[test]
fn synthetic_cache_subcache_count_is_bounded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let header = "SYNTHETIC_DYLD_CACHE\nscenario=bounds\narch=arm64\nuuid=u\n";
    let subcaches = write_synthetic_cache(
        dir.path(),
        &format!("{header}subcaches=18446744073709551615\n"),
    );
    let result = inspect_shared_cache(&subcaches).map(|_| ());
    assert!(
        matches!(result, Err(MachoError::MalformedSharedCache(_))),
        "subcaches count: expected MalformedSharedCache, got {result:?}"
    );
}

#[test]
fn cache_inventory_mismatch_is_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let header = "SYNTHETIC_DYLD_CACHE\nscenario=inventory\narch=arm64\nuuid=u\nsubcaches=0\n";

    let empty = write_synthetic_cache(dir.path(), &format!("{header}images=0\n"));
    let result = inspect_shared_cache(&empty).map(|_| ());
    assert!(
        matches!(result, Err(MachoError::MalformedSharedCache(_))),
        "empty inventory: expected MalformedSharedCache, got {result:?}"
    );

    let duplicate = write_synthetic_cache(
        dir.path(),
        &format!(
            "{header}images=2\n\
             image[0].install_name=/usr/lib/libdup.dylib\n\
             image[0].base_vmaddr=0x180000000\n\
             image[1].install_name=/usr/lib/libdup.dylib\n\
             image[1].base_vmaddr=0x180100000\n"
        ),
    );
    let result = inspect_shared_cache(&duplicate).map(|_| ());
    assert!(
        matches!(result, Err(MachoError::MalformedSharedCache(_))),
        "duplicate install name: expected MalformedSharedCache, got {result:?}"
    );
}

#[test]
fn text_fileoff_overflow_is_error() {
    let mut bytes = read_fixture("arm64-symbolized");
    let text = text_segment_command(&bytes);
    put_u64(&mut bytes, text + 40, 0xFFFF_FFFF_0000_0000); // fileoff
    put_u64(&mut bytes, text + 48, 0); // filesize
    let result = load_bytes(Some("text-fileoff".to_string()), bytes).map(|_| ());
    assert!(
        matches!(result, Err(MachoError::MalformedFatBinary(_))),
        "expected MalformedFatBinary, got {result:?}"
    );
}

#[test]
fn entry_offset_overflow_is_error() {
    let mut bytes = read_fixture("arm64-symbolized");
    let main = find_load_command(&bytes, |cmd, _| cmd == LC_MAIN);
    put_u64(&mut bytes, main + 8, u64::MAX); // entryoff
    let result = load_bytes(Some("entry-offset".to_string()), bytes).map(|_| ());
    assert!(
        matches!(result, Err(MachoError::MalformedFatBinary(_))),
        "expected MalformedFatBinary, got {result:?}"
    );
}

/// A thin arm64 executable whose load commands span more than 64 KiB, with
/// `LC_CODE_SIGNATURE` last. The signature blob is the real one from the
/// `objc-sample` fixture.
fn macho_with_large_load_commands() -> Vec<u8> {
    let donor = read_fixture("objc-sample");
    let donor_signature = find_load_command(&donor, |cmd, _| cmd == LC_CODE_SIGNATURE);
    let dataoff = u32_at(&donor, donor_signature + 8) as usize;
    let datasize = u32_at(&donor, donor_signature + 12) as usize;
    let signature = &donor[dataoff..dataoff + datasize];

    const SEGMENT_SIZE: u32 = 72;
    const FILLER_SIZE: u32 = 70_000;
    const SIGNATURE_COMMAND_SIZE: u32 = 16;
    let sizeofcmds = SEGMENT_SIZE + FILLER_SIZE + SIGNATURE_COMMAND_SIZE;
    let signature_offset = (32 + sizeofcmds as usize).next_multiple_of(16);
    let file_len = signature_offset + signature.len();

    let mut bytes = vec![0u8; file_len];
    put_u32(&mut bytes, 0, 0xfeed_facf); // MH_MAGIC_64
    put_u32(&mut bytes, 4, 0x0100_000c); // CPU_TYPE_ARM64
    put_u32(&mut bytes, 12, 2); // MH_EXECUTE
    put_u32(&mut bytes, 16, 3); // ncmds
    put_u32(&mut bytes, 20, sizeofcmds);

    let mut offset = 32;
    put_u32(&mut bytes, offset, LC_SEGMENT_64);
    put_u32(&mut bytes, offset + 4, SEGMENT_SIZE);
    bytes[offset + 8..offset + 14].copy_from_slice(b"__TEXT");
    put_u64(&mut bytes, offset + 24, 0x1_0000_0000); // vmaddr
    put_u64(
        &mut bytes,
        offset + 32,
        (file_len as u64).next_multiple_of(0x4000),
    );
    put_u64(&mut bytes, offset + 48, file_len as u64); // filesize
    put_u32(&mut bytes, offset + 56, 5); // maxprot r-x
    put_u32(&mut bytes, offset + 60, 5); // initprot r-x
    offset += SEGMENT_SIZE as usize;

    // A command id that no loader assigns meaning to; it only takes space.
    put_u32(&mut bytes, offset, 0x7fff_0001);
    put_u32(&mut bytes, offset + 4, FILLER_SIZE);
    offset += FILLER_SIZE as usize;

    put_u32(&mut bytes, offset, LC_CODE_SIGNATURE);
    put_u32(&mut bytes, offset + 4, SIGNATURE_COMMAND_SIZE);
    put_u32(&mut bytes, offset + 8, signature_offset as u32);
    put_u32(&mut bytes, offset + 12, signature.len() as u32);
    assert!(offset > 64 * 1024, "signature command must sit past 64 KiB");

    bytes[signature_offset..].copy_from_slice(signature);
    bytes
}

#[test]
fn large_load_commands_keep_signature() {
    let image = load_bytes(
        Some("large-load-commands".to_string()),
        macho_with_large_load_commands(),
    )
    .expect("load crafted executable");
    let info = read_codesign(&image)
        .expect("read code signature")
        .expect("signature past 64 KiB of load commands must be found");
    assert_eq!(info.identifier.as_deref(), Some("objc-sample"));
    assert!(info.adhoc, "flags {:#x}", info.flags);
}

#[test]
fn load_command_count_beyond_table_returns_promptly() {
    // A header that declares far more load commands than `sizeofcmds` can
    // hold, with a first command that does not advance the walk.
    let mut bytes = vec![0u8; 64];
    put_u32(&mut bytes, 0, 0xfeed_facf); // MH_MAGIC_64
    put_u32(&mut bytes, 4, 0x0100_000c); // CPU_TYPE_ARM64
    put_u32(&mut bytes, 12, 2); // MH_EXECUTE
    put_u32(&mut bytes, 16, u32::MAX); // ncmds
    put_u32(&mut bytes, 20, 8); // sizeofcmds
    put_u32(&mut bytes, 32, 0x7fff_0001); // cmd
    put_u32(&mut bytes, 36, 0); // cmdsize

    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = load_bytes(Some("load-command-count".to_string()), bytes).map(|_| ());
        let _ = sender.send(result);
    });
    let result = receiver
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("loading a 64-byte header must finish within 5 s");
    assert!(
        matches!(result, Err(MachoError::MalformedFatBinary(_))),
        "expected MalformedFatBinary, got {result:?}"
    );
}
