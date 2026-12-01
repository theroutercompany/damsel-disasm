//! The resolver on the real mappings of a real program.
//!
//! The program is a small position-independent C executable linked with
//! lld (`clang -O1 -fuse-ld=lld -pie`). lld lets adjacent segments share
//! a file page, so the one file page of this program is mapped four
//! times, each time with file offset 0. `readelf -lW` printed:
//!
//! ```text
//!   Type   Offset   VirtAddr           FileSiz  MemSiz   Flg
//!   LOAD   0x000000 0x0000000000000000 0x000728 0x000728 R
//!   LOAD   0x000730 0x0000000000001730 0x0001d0 0x0001d0 R E
//!   LOAD   0x000900 0x0000000000002900 0x0001f0 0x000700 RW
//!   LOAD   0x000af0 0x0000000000003af0 0x000050 0x000051 RW
//! ```
//!
//! `nm` printed `anchor` at 0x1820, `ro_text` at 0x690, `relro_table` at
//! 0x2910 and `data_word` at 0x3b00, and the running program printed the
//! runtime addresses of the same four objects, used below.

use damsel_observe::procfs::parse_maps;
use damsel_observe::{
    LoadSegment, MemoryRegion, ModuleLayout, ResolveError, region_containing, resolve,
};

const PATH: &str = "/work/dir with space/probe bin";

const MAPS: &str = "\
560f5d6c9000-560f5d6ca000 r--p 00000000 fe:00 688186                     /work/dir with space/probe bin
560f5d6ca000-560f5d6cb000 r-xp 00000000 fe:00 688186                     /work/dir with space/probe bin
560f5d6cb000-560f5d6cc000 r--p 00000000 fe:00 688186                     /work/dir with space/probe bin
560f5d6cc000-560f5d6cd000 rw-p 00000000 fe:00 688186                     /work/dir with space/probe bin
560f802c8000-560f802e9000 rw-p 00000000 00:00 0                          [heap]
7f0311600000-7f0311628000 r--p 00000000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f0311628000-7f03117b1000 r-xp 00028000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f03117b1000-7f0311800000 r--p 001b1000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f0311800000-7f0311804000 r--p 001ff000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f0311804000-7f0311806000 rw-p 00203000 fe:00 201390                     /usr/lib/x86_64-linux-gnu/libc.so.6
7f0311806000-7f0311813000 rw-p 00000000 00:00 0 
7ffd72db1000-7ffd72dd5000 rw-p 00000000 00:00 0                          [stack]
";

fn regions() -> Vec<MemoryRegion> {
    parse_maps(MAPS).expect("captured maps parse")
}

fn probe_layout() -> ModuleLayout {
    ModuleLayout {
        segments: vec![
            LoadSegment { address: 0x0000, file_offset: 0x000, file_size: 0x728 },
            LoadSegment { address: 0x1730, file_offset: 0x730, file_size: 0x1d0 },
            LoadSegment { address: 0x2900, file_offset: 0x900, file_size: 0x1f0 },
            LoadSegment { address: 0x3af0, file_offset: 0xaf0, file_size: 0x050 },
        ],
    }
}

#[test]
fn region_lookup_finds_the_mapping_or_nothing() {
    let regions = regions();
    let text = region_containing(&regions, 0x560f_5d6c_a820).expect("mapped");
    assert_eq!(text.start, 0x560f_5d6c_a000);
    assert!(text.permissions.execute);
    assert_eq!(
        region_containing(&regions, 0x560f_5d6c_9000).map(|region| region.start),
        Some(0x560f_5d6c_9000),
        "the first byte of a region belongs to it"
    );
    assert_eq!(
        region_containing(&regions, 0x560f_5d6c_d000).map(|region| region.start),
        None,
        "the end address of a region does not belong to it"
    );
    assert!(region_containing(&regions, 0x1000).is_none());
    assert!(region_containing(&regions, u64::MAX).is_none());
    assert!(region_containing(&[], 0x1000).is_none());
}

#[test]
fn runtime_addresses_resolve_to_the_addresses_nm_prints() {
    let regions = regions();
    let layout = probe_layout();
    // (what the program printed, what nm printed, file offset)
    let cases = [
        (0x560f_5d6c_a820_u64, 0x1820_u64, 0x820_u64), // anchor, code
        (0x560f_5d6c_9690, 0x0690, 0x690),             // ro_text, read-only data
        (0x560f_5d6c_b910, 0x2910, 0x910),             // relro_table, read-only after relocation
        (0x560f_5d6c_cb00, 0x3b00, 0xb00),             // data_word, writable data
    ];
    for (runtime, expected, file_offset) in cases {
        let location = resolve(&regions, runtime, &layout).expect("resolves");
        assert_eq!(location.static_address, expected, "runtime {runtime:#x}");
        assert_eq!(location.load_bias, 0x560f_5d6c_9000);
        assert_eq!(location.file_offset, file_offset);
        assert_eq!(location.path, PATH);
    }
}

#[test]
fn a_shared_file_page_resolves_by_load_bias_not_by_file_offset() {
    let regions = regions();
    let layout = probe_layout();
    // 0x...a100 lies in the executable mapping, before the first byte of
    // code (the code segment starts at 0x1730). Its file offset, 0x100,
    // belongs to the bytes of the read-only first segment. Its static
    // address is still 0x1100: the page is mapped once per segment.
    let location = resolve(&regions, 0x560f_5d6c_a100, &layout).expect("resolves");
    assert_eq!(location.static_address, 0x1100);
    assert_eq!(location.file_offset, 0x100);
    // Zero-filled tail of the last segment, inside its file-mapped page.
    let location = resolve(&regions, 0x560f_5d6c_cb48, &layout).expect("resolves");
    assert_eq!(location.static_address, 0x3b48);
}

#[test]
fn addresses_without_a_file_or_a_mapping_say_so() {
    let regions = regions();
    let layout = probe_layout();
    assert_eq!(
        resolve(&regions, 0x560f_802c_8010, &layout),
        Err(ResolveError::NoFile { address: 0x560f_802c_8010 }),
        "heap"
    );
    assert_eq!(
        resolve(&regions, 0x7f03_1180_6000, &layout),
        Err(ResolveError::NoFile { address: 0x7f03_1180_6000 }),
        "anonymous memory after libc"
    );
    assert_eq!(
        resolve(&regions, 0x10, &layout),
        Err(ResolveError::NotMapped { address: 0x10 })
    );
    assert_eq!(
        resolve(&regions, 0x560f_5d6c_a820, &ModuleLayout::default()),
        Err(ResolveError::NoLoadSegments)
    );
}

#[test]
fn a_layout_that_is_not_the_mapped_file_is_refused() {
    let regions = regions();
    // The probe's segment table against the libc mappings: the lowest
    // libc mapping holds the first segment, but the code mapping's file
    // offset (0x28000) contradicts every probe segment.
    let libc_code = 0x7f03_1162_8000_u64 + 0x1234;
    assert_eq!(
        resolve(&regions, libc_code, &probe_layout()),
        Err(ResolveError::LayoutMismatch {
            address: libc_code,
            path: "/usr/lib/x86_64-linux-gnu/libc.so.6".to_string(),
        })
    );
    // A file whose first segment starts past the lowest mapping.
    let shifted = ModuleLayout {
        segments: vec![LoadSegment { address: 0x40_0000, file_offset: 0x5000, file_size: 0x100 }],
    };
    assert_eq!(
        resolve(&regions, 0x560f_5d6c_a820, &shifted),
        Err(ResolveError::FirstSegmentNotMapped { path: PATH.to_string() })
    );
}

#[test]
fn a_second_copy_of_the_file_mapped_elsewhere_has_its_own_bias() {
    // The same file loaded twice (two instances with a gap between
    // them): each address resolves against its own instance.
    let text = "\
100000-101000 r--p 00000000 fe:00 688186                     /work/dir with space/probe bin
101000-102000 r-xp 00000000 fe:00 688186                     /work/dir with space/probe bin
300000-301000 r--p 00000000 fe:00 688186                     /work/dir with space/probe bin
301000-302000 r-xp 00000000 fe:00 688186                     /work/dir with space/probe bin
";
    let regions = parse_maps(text).expect("parses");
    let layout = probe_layout();
    let first = resolve(&regions, 0x10_1820, &layout).expect("resolves");
    let second = resolve(&regions, 0x30_1820, &layout).expect("resolves");
    assert_eq!((first.static_address, first.load_bias), (0x1820, 0x10_0000));
    assert_eq!((second.static_address, second.load_bias), (0x1820, 0x30_0000));
}

#[test]
fn a_fixed_position_executable_has_bias_zero() {
    // A non-PIE x86_64 layout: first segment at 0x400000.
    let text = "\
00400000-00401000 r--p 00000000 fe:00 77                         /work/fixed
00401000-00402000 r-xp 00001000 fe:00 77                         /work/fixed
";
    let regions = parse_maps(text).expect("parses");
    let layout = ModuleLayout {
        segments: vec![
            LoadSegment { address: 0x40_0000, file_offset: 0x0, file_size: 0x500 },
            LoadSegment { address: 0x40_1000, file_offset: 0x1000, file_size: 0x300 },
        ],
    };
    let location = resolve(&regions, 0x40_1010, &layout).expect("resolves");
    assert_eq!(location.static_address, 0x40_1010);
    assert_eq!(location.load_bias, 0);
    assert_eq!(location.file_offset, 0x1010);
}
