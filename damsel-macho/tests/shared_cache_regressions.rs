//! Shared-cache and kernelcache regressions (B14). Each test drives the
//! production path: `inspect_shared_cache` on a dyld cache file written in
//! the real on-disk format, the synthetic text-format cache, the projection
//! store, or `project_entry` on a fileset file. The `real_cache_*` variants
//! run only when `DAMSEL_REAL_DYLD_SHARED_CACHE_ROOT` names a host cache.

use damsel_core::CacheLookupResult;
use damsel_macho::{
    MachoError, SharedCacheSession, build_index, inspect_kernelcache, inspect_shared_cache,
    project_entry, projection_digest, projection_dir_for, read_projection_cache_for_test,
    write_projection,
};
use object::LittleEndian;
use object::macho::{
    DyldCacheHeader, DyldCacheImageInfo, DyldCacheMappingAndSlideInfo, DyldSubCacheEntryV1,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::mem::offset_of;
use std::path::{Path, PathBuf};

/// Records the largest single allocation request made on the current
/// thread, so a test can prove an allocation was not sized by a cap.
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

const REAL_CACHE_ROOT_ENV: &str = "DAMSEL_REAL_DYLD_SHARED_CACHE_ROOT";
const CACHE_MAGIC_ARM64E: [u8; 16] = *b"dyld_v1  arm64e\0";
const CACHE_BASE: u64 = 0x1_8000_0000;
const LINKEDIT_BASE: u64 = 0x1_9000_0000;
const PAGE: u64 = 0x4000;
const LINKEDIT_FILEOFF: u64 = 2 * PAGE;
/// Offset of `__text` inside each fabricated image's `__TEXT` segment.
const TEXT_SECTION_OFFSET: u64 = 0x400;

const LC_SYMTAB: u32 = 0x2;
const LC_ID_DYLIB: u32 = 0xd;
const LC_SEGMENT_64: u32 = 0x19;
const LC_DYLD_EXPORTS_TRIE: u32 = 0x8000_0033;
const LC_LAZY_LOAD_DYLIB_INFO: u32 = 0x3a;

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_name(bytes: &mut [u8], offset: usize, name: &str) {
    bytes[offset..offset + name.len()].copy_from_slice(name.as_bytes());
}

/// The bytes a fabricated image carries in `__text`: distinct per image.
fn text_pattern(seed: u8) -> Vec<u8> {
    (0..64u8).map(|i| i.wrapping_mul(7) ^ seed).collect()
}

/// `__LINKEDIT` placement of a fabricated image: VM address, file offset in
/// its member, and the export trie written at that file offset.
struct Linkedit {
    vmaddr: u64,
    fileoff: u64,
    trie: Vec<u8>,
}

/// Header and load commands of a one-page arm64 dylib whose `__TEXT`
/// segment starts at `vmaddr` / `fileoff` (the header is the first byte of
/// `__TEXT`, as in a real cache image).
fn image_header(
    install_name: &str,
    vmaddr: u64,
    fileoff: u64,
    linkedit: Option<&Linkedit>,
) -> Vec<u8> {
    let mut commands = Vec::new();

    let mut text = vec![0u8; 72 + 80];
    put_u32(&mut text, 0, LC_SEGMENT_64);
    put_u32(&mut text, 4, 72 + 80);
    put_name(&mut text, 8, "__TEXT");
    put_u64(&mut text, 24, vmaddr);
    put_u64(&mut text, 32, PAGE);
    put_u64(&mut text, 40, fileoff);
    put_u64(&mut text, 48, PAGE);
    put_u32(&mut text, 56, 5);
    put_u32(&mut text, 60, 5);
    put_u32(&mut text, 64, 1);
    put_name(&mut text, 72, "__text");
    put_name(&mut text, 88, "__TEXT");
    put_u64(&mut text, 104, vmaddr + TEXT_SECTION_OFFSET);
    put_u64(&mut text, 112, text_pattern(0).len() as u64);
    put_u32(&mut text, 120, (fileoff + TEXT_SECTION_OFFSET) as u32);
    put_u32(&mut text, 124, 2);
    put_u32(&mut text, 136, 0x8000_0400);
    commands.push(text);

    if let Some(linkedit) = linkedit {
        let mut segment = vec![0u8; 72];
        put_u32(&mut segment, 0, LC_SEGMENT_64);
        put_u32(&mut segment, 4, 72);
        put_name(&mut segment, 8, "__LINKEDIT");
        put_u64(&mut segment, 24, linkedit.vmaddr);
        put_u64(&mut segment, 32, PAGE);
        put_u64(&mut segment, 40, linkedit.fileoff);
        put_u64(&mut segment, 48, PAGE);
        put_u32(&mut segment, 56, 1);
        put_u32(&mut segment, 60, 1);
        commands.push(segment);

        let mut trie = vec![0u8; 16];
        put_u32(&mut trie, 0, LC_DYLD_EXPORTS_TRIE);
        put_u32(&mut trie, 4, 16);
        put_u32(&mut trie, 8, linkedit.fileoff as u32);
        put_u32(&mut trie, 12, linkedit.trie.len() as u32);
        commands.push(trie);

        let mut symtab = vec![0u8; 24];
        put_u32(&mut symtab, 0, LC_SYMTAB);
        put_u32(&mut symtab, 4, 24);
        put_u32(&mut symtab, 8, linkedit.fileoff as u32);
        put_u32(&mut symtab, 16, linkedit.fileoff as u32);
        commands.push(symtab);
    }

    let name_len = (install_name.len() + 1).next_multiple_of(8);
    let mut id = vec![0u8; 24 + name_len];
    put_u32(&mut id, 0, LC_ID_DYLIB);
    put_u32(&mut id, 4, (24 + name_len) as u32);
    put_u32(&mut id, 8, 24);
    put_name(&mut id, 24, install_name);
    commands.push(id);

    let sizeofcmds: usize = commands.iter().map(Vec::len).sum();
    let mut header = vec![0u8; 32];
    put_u32(&mut header, 0, 0xfeed_facf);
    put_u32(&mut header, 4, 0x0100_000c);
    put_u32(&mut header, 12, 6); // MH_DYLIB
    put_u32(&mut header, 16, commands.len() as u32);
    put_u32(&mut header, 20, sizeofcmds as u32);
    put_u32(&mut header, 24, 0x8000_0000); // MH_DYLIB_IN_CACHE
    header.extend(commands.concat());
    header
}

/// One image of a fabricated cache: install name, `__TEXT` VM address (its
/// file offset in the root member is `vmaddr - CACHE_BASE`), and an
/// optional `__LINKEDIT` stored in the subcache member.
struct CacheImage {
    install_name: &'static str,
    vmaddr: u64,
    seed: u8,
    linkedit: Option<Linkedit>,
}

/// Root header layout shared with `shared_cache_load_matrix.rs`: mappings
/// at 0x1c8 (mapping-and-slide-info form), subcache entries at 0x1f0,
/// images at 0x220, install names from 0x300.
fn cache_header(
    bytes: &mut [u8],
    uuid: [u8; 16],
    mapping: (u64, u64, u64),
    images: usize,
    subcaches: u32,
) {
    bytes[..16].copy_from_slice(&CACHE_MAGIC_ARM64E);
    let header_u32 = [
        (
            offset_of!(DyldCacheHeader<LittleEndian>, mapping_offset),
            0x1c8,
        ),
        (offset_of!(DyldCacheHeader<LittleEndian>, mapping_count), 1),
        (
            offset_of!(DyldCacheHeader<LittleEndian>, mapping_with_slide_offset),
            0x1c8,
        ),
        (
            offset_of!(DyldCacheHeader<LittleEndian>, mapping_with_slide_count),
            1,
        ),
        (
            offset_of!(DyldCacheHeader<LittleEndian>, images_offset),
            0x220,
        ),
        (
            offset_of!(DyldCacheHeader<LittleEndian>, images_count),
            images as u32,
        ),
        (
            offset_of!(DyldCacheHeader<LittleEndian>, sub_cache_array_offset),
            0x1f0,
        ),
        (
            offset_of!(DyldCacheHeader<LittleEndian>, sub_cache_array_count),
            subcaches,
        ),
        (offset_of!(DyldCacheHeader<LittleEndian>, platform), 1),
    ];
    for (offset, value) in header_u32 {
        put_u32(bytes, offset, value);
    }
    let uuid_offset = offset_of!(DyldCacheHeader<LittleEndian>, uuid);
    bytes[uuid_offset..uuid_offset + 16].copy_from_slice(&uuid);
    let (address, size, file_offset) = mapping;
    let m = 0x1c8;
    put_u64(
        bytes,
        m + offset_of!(DyldCacheMappingAndSlideInfo<LittleEndian>, address),
        address,
    );
    put_u64(
        bytes,
        m + offset_of!(DyldCacheMappingAndSlideInfo<LittleEndian>, size),
        size,
    );
    put_u64(
        bytes,
        m + offset_of!(DyldCacheMappingAndSlideInfo<LittleEndian>, file_offset),
        file_offset,
    );
    put_u32(
        bytes,
        m + offset_of!(DyldCacheMappingAndSlideInfo<LittleEndian>, max_prot),
        5,
    );
    put_u32(
        bytes,
        m + offset_of!(DyldCacheMappingAndSlideInfo<LittleEndian>, init_prot),
        5,
    );
}

/// Write a dyld cache in the real on-disk format: a root member holding
/// every image's `__TEXT` (one mapping from file offset 0), plus a `.1`
/// subcache member holding the `__LINKEDIT` pages when any image has one.
fn write_cache(dir: &Path, root_len: u64, images: &[CacheImage]) -> PathBuf {
    let root_uuid = [0x5a; 16];
    let sub_uuid = [0x5b; 16];
    let has_sub = images.iter().any(|image| image.linkedit.is_some());
    let mut root = vec![0u8; root_len as usize];
    cache_header(
        &mut root,
        root_uuid,
        (CACHE_BASE, root_len, 0),
        images.len(),
        u32::from(has_sub),
    );
    if has_sub {
        let entry = 0x1f0 + offset_of!(DyldSubCacheEntryV1<LittleEndian>, uuid);
        root[entry..entry + 16].copy_from_slice(&sub_uuid);
    }
    // `__LINKEDIT` sits at member offset LINKEDIT_FILEOFF, which differs
    // from its packed offset in a projection (PAGE), so an offset that is
    // not rewritten points at the wrong bytes.
    let mut sub = vec![0u8; (LINKEDIT_FILEOFF + PAGE) as usize];
    cache_header(
        &mut sub,
        sub_uuid,
        (LINKEDIT_BASE, PAGE, LINKEDIT_FILEOFF),
        0,
        0,
    );

    let mut name_offset = 0x300usize;
    for (index, image) in images.iter().enumerate() {
        let info = 0x220 + index * std::mem::size_of::<DyldCacheImageInfo<LittleEndian>>();
        put_u64(
            &mut root,
            info + offset_of!(DyldCacheImageInfo<LittleEndian>, address),
            image.vmaddr,
        );
        put_u32(
            &mut root,
            info + offset_of!(DyldCacheImageInfo<LittleEndian>, path_file_offset),
            name_offset as u32,
        );
        put_name(&mut root, name_offset, image.install_name);
        name_offset += image.install_name.len() + 1;

        let fileoff = image.vmaddr - CACHE_BASE;
        let header = image_header(
            image.install_name,
            image.vmaddr,
            fileoff,
            image.linkedit.as_ref(),
        );
        let start = fileoff as usize;
        root[start..start + header.len()].copy_from_slice(&header);
        let text = start + TEXT_SECTION_OFFSET as usize;
        let pattern = text_pattern(image.seed);
        root[text..text + pattern.len()].copy_from_slice(&pattern);
        if let Some(linkedit) = &image.linkedit {
            let at = linkedit.fileoff as usize;
            sub[at..at + linkedit.trie.len()].copy_from_slice(&linkedit.trie);
        }
    }

    let path = dir.join("dyld_shared_cache_arm64e");
    std::fs::write(&path, root).expect("write root member");
    if has_sub {
        std::fs::write(dir.join("dyld_shared_cache_arm64e.1"), sub).expect("write subcache member");
    }
    path
}

/// Export trie with one weak definition `_weak_symbol` at image offset 0x400.
fn weak_export_trie() -> Vec<u8> {
    let mut trie = vec![0x00, 0x01];
    trie.extend_from_slice(b"_weak_symbol\0");
    let child = trie.len() as u8 + 1;
    trie.push(child);
    // terminal size 3: flags = EXPORT_SYMBOL_FLAGS_WEAK_DEFINITION, offset ULEB 0x400
    trie.extend_from_slice(&[0x03, 0x04, 0x80, 0x08, 0x00]);
    trie
}

fn image_named(result: &CacheLookupResult) -> Option<&str> {
    match result {
        CacheLookupResult::ExactSymbol { image, .. }
        | CacheLookupResult::NearestSymbol { image, .. } => Some(image.install_name.as_str()),
        CacheLookupResult::MappingOnly { image, .. } => {
            image.as_ref().map(|image| image.install_name.as_str())
        }
    }
}

#[test]
fn lookup_picks_containing_image() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = write_cache(
        dir.path(),
        4 * PAGE,
        &[
            CacheImage {
                install_name: "/usr/lib/libfirst.dylib",
                vmaddr: CACHE_BASE + PAGE,
                seed: 1,
                linkedit: None,
            },
            CacheImage {
                install_name: "/usr/lib/libsecond.dylib",
                vmaddr: CACHE_BASE + 2 * PAGE,
                seed: 2,
                linkedit: None,
            },
        ],
    );
    let session = inspect_shared_cache(&root).expect("inspect fabricated cache");
    let result = session
        .lookup_cache_vmaddr(CACHE_BASE + 2 * PAGE + 0x100)
        .expect("lookup inside the second image");
    assert_eq!(
        image_named(&result),
        Some("/usr/lib/libsecond.dylib"),
        "an address inside the second image must resolve to it: {result:?}"
    );
}

#[test]
fn lookup_picks_containing_image_synthetic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("dyld_shared_cache_arm64");
    std::fs::write(
        &root,
        "SYNTHETIC_DYLD_CACHE\nscenario=overlap\narch=arm64\nuuid=u\nsubcaches=0\nimages=2\n\
         image[0].install_name=/usr/lib/libSystem.B.dylib\nimage[0].base_vmaddr=0x180000000\n\
         image[1].install_name=/usr/lib/libobjc.A.dylib\nimage[1].base_vmaddr=0x180008000\n",
    )
    .expect("write synthetic cache");
    let session = inspect_shared_cache(&root).expect("inspect synthetic cache");
    let result = session
        .lookup_cache_vmaddr(0x1_8000_9000)
        .expect("lookup inside the second image");
    assert_eq!(
        image_named(&result),
        Some("/usr/lib/libobjc.A.dylib"),
        "an address past the second base must resolve to the second image: {result:?}"
    );
}

fn projected_text(session: &SharedCacheSession, install_name: &str) -> Vec<u8> {
    let projected = session.project_image(install_name).expect("project image");
    let section = projected
        .image
        .section_by_name("__text")
        .expect("__text section");
    projected
        .image
        .bytes_for_section(section)
        .expect("__text bytes")
        .to_vec()
}

#[test]
fn projected_text_matches_cache_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    // __TEXT sits at root file offset 0x4000; __LINKEDIT sits at the same
    // offset in the subcache member.
    let root = write_cache(
        dir.path(),
        2 * PAGE,
        &[CacheImage {
            install_name: "/usr/lib/libsplit.dylib",
            vmaddr: CACHE_BASE + PAGE,
            seed: 0x3c,
            linkedit: Some(Linkedit {
                vmaddr: LINKEDIT_BASE,
                fileoff: LINKEDIT_FILEOFF,
                trie: weak_export_trie(),
            }),
        }],
    );
    let session = inspect_shared_cache(&root).expect("inspect fabricated cache");
    assert_eq!(
        projected_text(&session, "/usr/lib/libsplit.dylib"),
        text_pattern(0x3c),
        "projected __text must hold the image's own bytes"
    );
}

#[test]
fn projected_linkedit_data_offsets_rewritten() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = write_cache(
        dir.path(),
        2 * PAGE,
        &[CacheImage {
            install_name: "/usr/lib/liblazy.dylib",
            vmaddr: CACHE_BASE + PAGE,
            seed: 0x4c,
            linkedit: Some(Linkedit {
                vmaddr: LINKEDIT_BASE,
                fileoff: LINKEDIT_FILEOFF,
                trie: weak_export_trie(),
            }),
        }],
    );
    // Turn the export-trie command into LC_LAZY_LOAD_DYLIB_INFO, which uses
    // the same linkedit_data_command layout. Commands: __TEXT segment with
    // one section (152 bytes), __LINKEDIT segment (72), then the trie.
    let command = (PAGE + 32 + 152 + 72) as usize;
    let mut bytes = std::fs::read(&root).expect("read root member");
    assert_eq!(
        &bytes[command..command + 4],
        &LC_DYLD_EXPORTS_TRIE.to_le_bytes()
    );
    put_u32(&mut bytes, command, LC_LAZY_LOAD_DYLIB_INFO);
    std::fs::write(&root, bytes).expect("write root member");

    let session = inspect_shared_cache(&root).expect("inspect fabricated cache");
    session
        .project_image("/usr/lib/liblazy.dylib")
        .expect("project image");
    let projected = read_projection_cache_for_test(
        &projection_dir_for(&root),
        projection_digest(session.cache()),
        0,
    )
    .expect("stored projection");
    let read = |at: usize| u32::from_le_bytes(projected[at..at + 4].try_into().unwrap()) as usize;
    let command = 32 + 152 + 72;
    assert_eq!(read(command) as u32, LC_LAZY_LOAD_DYLIB_INFO);
    let (dataoff, datasize) = (read(command + 8), read(command + 12));
    assert_eq!(
        projected.get(dataoff..dataoff + datasize),
        Some(weak_export_trie().as_slice()),
        "LC_LAZY_LOAD_DYLIB_INFO dataoff {dataoff:#x} must point at its payload"
    );
}

#[test]
fn projection_size_bounded_by_segments() {
    let dir = tempfile::tempdir().expect("tempdir");
    // A one-page image 4 MiB into its member.
    let deep = 256 * PAGE;
    let root = write_cache(
        dir.path(),
        deep + PAGE,
        &[CacheImage {
            install_name: "/usr/lib/libdeep.dylib",
            vmaddr: CACHE_BASE + deep,
            seed: 9,
            linkedit: None,
        }],
    );
    let session = inspect_shared_cache(&root).expect("inspect fabricated cache");
    let projected = session
        .project_image("/usr/lib/libdeep.dylib")
        .expect("project image");
    let segment_bytes: u64 = projected
        .image
        .segments()
        .iter()
        .map(|segment| segment.file_size)
        .sum();
    let len = projected.image.slice_bytes().len() as u64;
    assert!(
        len <= 2 * segment_bytes,
        "projection of {len:#x} bytes for {segment_bytes:#x} bytes of segments"
    );
}

#[test]
fn cache_exports_report_trie_kinds() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = write_cache(
        dir.path(),
        2 * PAGE,
        &[CacheImage {
            install_name: "/usr/lib/libweak.dylib",
            vmaddr: CACHE_BASE + PAGE,
            seed: 4,
            linkedit: Some(Linkedit {
                vmaddr: LINKEDIT_BASE,
                fileoff: LINKEDIT_FILEOFF,
                trie: weak_export_trie(),
            }),
        }],
    );
    let session = inspect_shared_cache(&root).expect("inspect fabricated cache");
    let exports = session
        .exports_for_image("/usr/lib/libweak.dylib")
        .expect("exports");
    let weak = exports.iter().find(|export| export.name == "_weak_symbol");
    assert_eq!(
        weak.map(|export| (export.kind.as_str(), export.cache_vmaddr)),
        Some(("weak-definition", Some(CACHE_BASE + PAGE + 0x400))),
        "exports: {exports:?}"
    );
}

#[test]
fn projection_digest_per_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let (old_cache, new_cache) = (0x0d1u64, 0x0d2u64);
    write_projection(&store, old_cache, 7, b"image seven of the old cache");
    write_projection(&store, new_cache, 5, b"image five of the new cache");
    assert_eq!(
        read_projection_cache_for_test(&store, new_cache, 7),
        None,
        "image 7 was projected from the old cache and must not be served for the new one"
    );
    assert_eq!(
        read_projection_cache_for_test(&store, new_cache, 5).as_deref(),
        Some(&b"image five of the new cache"[..])
    );
}

#[test]
fn projection_read_allocates_by_content() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("store");
    let bytes = vec![0x5au8; 4096];
    write_projection(&store, 0x0d3, 1, &bytes);
    PEAK_REQUEST.with(|peak| peak.set(0));
    let read = read_projection_cache_for_test(&store, 0x0d3, 1);
    let peak = PEAK_REQUEST.with(Cell::get);
    assert_eq!(read, Some(bytes));
    assert!(
        peak <= 1 << 20,
        "reading a 4 KiB projection made a single allocation of {peak} bytes"
    );
}

#[test]
fn tampered_index_falls_back_to_full_parse() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = write_cache(
        dir.path(),
        3 * PAGE,
        &[CacheImage {
            install_name: "/usr/lib/libindexed.dylib",
            vmaddr: CACHE_BASE + PAGE,
            seed: 5,
            linkedit: None,
        }],
    );
    let session = inspect_shared_cache(&root).expect("inspect fabricated cache");
    let stats = build_index(session.cache(), &root).expect("build index");
    // Freshness keys still match; only the image list is inconsistent.
    let index = rusqlite::Connection::open(&stats.index_path).expect("open index");
    index
        .execute("UPDATE meta SET value = '[]' WHERE key = 'images_json'", [])
        .expect("tamper index");
    drop(index);

    let reloaded = inspect_shared_cache(&root).expect("an invalid index must be treated as stale");
    let names: Vec<&str> = reloaded
        .cache()
        .images()
        .iter()
        .map(|image| image.install_name.as_str())
        .collect();
    assert_eq!(names, ["/usr/lib/libindexed.dylib"]);
}

/// MH_FILESET file with one entry whose `__TEXT_EXEC` segment sits at an
/// absolute file offset past the entry's own header, as in real kernel
/// collections. The fileset constants are the `<mach-o/loader.h>` values.
#[test]
fn kernelcache_entry_absolute_fileoff() {
    let dir = tempfile::tempdir().expect("tempdir");
    let entry_off = PAGE;
    let exec_off = 3 * PAGE;
    let entry_vm = 0xffff_fe00_0700_0000u64;
    let exec_vm = entry_vm + 0x10_0000;

    let mut entry = vec![0u8; 32 + 72 + 72 + 80];
    put_u32(&mut entry, 0, 0xfeed_facf);
    put_u32(&mut entry, 4, 0x0100_000c);
    put_u32(&mut entry, 12, 2); // MH_EXECUTE
    put_u32(&mut entry, 16, 2);
    put_u32(&mut entry, 20, 72 + 72 + 80);
    let text = 32;
    put_u32(&mut entry, text, LC_SEGMENT_64);
    put_u32(&mut entry, text + 4, 72);
    put_name(&mut entry, text + 8, "__TEXT");
    put_u64(&mut entry, text + 24, entry_vm);
    put_u64(&mut entry, text + 32, PAGE);
    put_u64(&mut entry, text + 40, entry_off);
    put_u64(&mut entry, text + 48, PAGE);
    put_u32(&mut entry, text + 56, 5);
    put_u32(&mut entry, text + 60, 5);
    let exec = text + 72;
    put_u32(&mut entry, exec, LC_SEGMENT_64);
    put_u32(&mut entry, exec + 4, 72 + 80);
    put_name(&mut entry, exec + 8, "__TEXT_EXEC");
    put_u64(&mut entry, exec + 24, exec_vm);
    put_u64(&mut entry, exec + 32, PAGE);
    put_u64(&mut entry, exec + 40, exec_off);
    put_u64(&mut entry, exec + 48, PAGE);
    put_u32(&mut entry, exec + 56, 5);
    put_u32(&mut entry, exec + 60, 5);
    put_u32(&mut entry, exec + 64, 1);
    put_name(&mut entry, exec + 72, "__text");
    put_name(&mut entry, exec + 88, "__TEXT_EXEC");
    put_u64(&mut entry, exec + 104, exec_vm);
    put_u64(&mut entry, exec + 112, 64);
    put_u32(&mut entry, exec + 120, exec_off as u32);
    put_u32(&mut entry, exec + 124, 2);
    put_u32(&mut entry, exec + 136, 0x8000_0400);

    let entry_id = "com.apple.kernel";
    let mut fileset = vec![0u8; (4 * PAGE) as usize];
    let command_len = (32 + entry_id.len() + 1).next_multiple_of(8);
    put_u32(&mut fileset, 0, 0xfeed_facf);
    put_u32(&mut fileset, 4, 0x0100_000c);
    put_u32(&mut fileset, 12, 0xc); // MH_FILESET
    put_u32(&mut fileset, 16, 1);
    put_u32(&mut fileset, 20, command_len as u32);
    put_u32(&mut fileset, 32, 0x35 | 0x8000_0000); // LC_FILESET_ENTRY
    put_u32(&mut fileset, 36, command_len as u32);
    put_u64(&mut fileset, 40, entry_vm);
    put_u64(&mut fileset, 48, entry_off);
    put_u32(&mut fileset, 56, 32);
    put_name(&mut fileset, 64, entry_id);
    let at = entry_off as usize;
    fileset[at..at + entry.len()].copy_from_slice(&entry);
    let code = text_pattern(0x77);
    let at = exec_off as usize;
    fileset[at..at + code.len()].copy_from_slice(&code);

    let path = dir.path().join("kernelcache");
    std::fs::write(&path, fileset).expect("write fileset");
    let inventory = inspect_kernelcache(&path).expect("inspect fileset");
    let image = project_entry(&inventory, entry_id).expect("project entry");
    let section = image.section_by_name("__text").expect("__text section");
    assert_eq!(
        image.bytes_for_section(section).map(<[u8]>::to_vec),
        Some(code)
    );
}

fn real_cache_session() -> Option<SharedCacheSession> {
    let root = std::env::var_os(REAL_CACHE_ROOT_ENV)?;
    Some(inspect_shared_cache(PathBuf::from(root)).expect("inspect real shared cache"))
}

#[test]
fn real_cache_lookup_picks_containing_image() {
    let Some(session) = real_cache_session() else {
        return;
    };
    let images = session.cache().images();
    let mut by_base: Vec<_> = images.iter().collect();
    by_base.sort_by_key(|image| image.image_base_vmaddr);
    let target = by_base
        .windows(2)
        .find(|pair| pair[0].member_index == pair[1].member_index && pair[1].image_index > 0)
        .map(|pair| pair[1])
        .expect("two adjacent images in one member");
    let result = session
        .lookup_cache_vmaddr(target.image_base_vmaddr + 0x100)
        .expect("lookup");
    assert_eq!(
        image_named(&result),
        Some(target.install_name.as_str()),
        "{result:?}"
    );
}

/// Compare each sampled image's projected `__text` with the bytes the
/// `object` crate reads from the cache members at the same address.
#[test]
fn real_cache_projected_text_matches_cache_bytes() {
    use object::read::macho::{DyldCache, MachOFile64};
    use object::read::{Object, ObjectSection};

    let Some(session) = real_cache_session() else {
        return;
    };
    let root = session.cache().path().to_path_buf();
    let read = |path: &Path| std::fs::read(path).expect("read cache member");
    let root_bytes = read(&root);
    let members: Vec<Vec<u8>> = session.cache().members()[1..]
        .iter()
        .map(|member| read(&member.path))
        .collect();
    let member_refs: Vec<&[u8]> = members.iter().map(Vec::as_slice).collect();
    let cache = DyldCache::<object::Endianness, &[u8]>::parse(&root_bytes, &member_refs)
        .expect("parse cache with object");
    // Select by basename: the same libraries have another install-name
    // prefix in a cache that is not the main system cache.
    let mut compared = 0;
    for basename in ["libdispatch.dylib", "libsystem_platform.dylib"] {
        let Some(record) = session
            .cache()
            .images_by_basename(basename)
            .first()
            .copied()
        else {
            continue;
        };
        let install_name = record.install_name.as_str();
        let image = cache
            .images()
            .nth(record.image_index as usize)
            .expect("object image");
        let file = MachOFile64::<object::Endianness, &[u8]>::parse_dyld_cache_image(&image)
            .expect("object parse");
        let expected = file
            .section_by_name("__text")
            .expect("__text")
            .data()
            .expect("data");
        assert!(
            projected_text(&session, install_name) == expected,
            "{install_name}: projected __text differs from the cache"
        );
        compared += 1;
    }
    assert!(compared > 0, "the cache holds none of the sampled images");
}

#[test]
fn real_cache_export_kinds() {
    let Some(session) = real_cache_session() else {
        return;
    };
    let exports = session
        .exports_for_image("/usr/lib/system/libsystem_platform.dylib")
        .expect("exports");
    assert!(
        exports.iter().any(|export| export.kind != "regular"),
        "libsystem_platform exports resolvers; got only regular exports"
    );
}

#[test]
fn malformed_cache_errors_are_typed() {
    // Guard for the fabricated-cache builder itself: a missing subcache
    // member is a typed error, so the tests above exercise real parsing.
    let dir = tempfile::tempdir().expect("tempdir");
    let root = write_cache(
        dir.path(),
        2 * PAGE,
        &[CacheImage {
            install_name: "/usr/lib/libsplit.dylib",
            vmaddr: CACHE_BASE + PAGE,
            seed: 1,
            linkedit: Some(Linkedit {
                vmaddr: LINKEDIT_BASE,
                fileoff: LINKEDIT_FILEOFF,
                trie: weak_export_trie(),
            }),
        }],
    );
    std::fs::remove_file(dir.path().join("dyld_shared_cache_arm64e.1")).expect("remove member");
    let result = inspect_shared_cache(&root).map(|_| ());
    assert!(
        matches!(result, Err(MachoError::IncompleteSharedCacheSet(_))),
        "{result:?}"
    );
}
