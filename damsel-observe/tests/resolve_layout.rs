//! The resolver on the real mappings of real programs.
//!
//! Every memory map below is the text a Linux 6.18 x86_64 kernel (4 KiB
//! pages) printed for a running program, cut down to the lines of the
//! program's own file and its heap, with the directory replaced by
//! `/work`. Every segment table is what `readelf -lW` printed for that
//! file (`Offset`, `VirtAddr`, `FileSiz`, flags), and every expected
//! static address is what `nm` printed. The runtime addresses are what
//! the program printed about itself.
//!
//! The programs are one small C file (a function `anchor`, a string
//! `ro_text`, a table of pointers `relro_table`, an integer `data_word`)
//! built with clang 18 and linked in different ways.

use damsel_observe::procfs::parse_maps;
use damsel_observe::{
    Backing, LoadSegment, MemoryRegion, ModuleLayout, Permissions, ResolveError, load_biases,
    region_containing, resolve,
};

fn segment(file_offset: u64, address: u64, file_size: u64, executable: bool) -> LoadSegment {
    LoadSegment {
        address,
        file_offset,
        file_size,
        executable,
    }
}

fn regions_of(maps: &str) -> Vec<MemoryRegion> {
    parse_maps(maps).expect("captured maps parse")
}

fn mismatch(address: u64, path: &str) -> Result<damsel_observe::StaticLocation, ResolveError> {
    Err(ResolveError::LayoutMismatch {
        address,
        path: path.to_string(),
    })
}

fn outside(address: u64, path: &str) -> Result<damsel_observe::StaticLocation, ResolveError> {
    Err(ResolveError::OutsideSegments {
        address,
        path: path.to_string(),
    })
}

// ---------------------------------------------------------------------
// lld, position-independent (`clang -O1 -fuse-ld=lld -pie`), in a
// directory with a space in its name. lld lets adjacent segments share
// a file page, so the one file page of this program is mapped four
// times, each time with file offset 0.
//
//   LOAD 0x000000 0x0000 0x000728 R
//   LOAD 0x000730 0x1730 0x0001d0 R E
//   LOAD 0x000900 0x2900 0x0001f0 RW   (MemSiz 0x700)
//   LOAD 0x000af0 0x3af0 0x000050 RW   (MemSiz 0x051)
//   nm: ro_text 0x690, anchor 0x1820, relro_table 0x2910, data_word 0x3b00
// ---------------------------------------------------------------------

const PROBE: &str = "/work/dir with space/probe bin";

const PROBE_MAPS: &str = "\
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

fn probe_layout() -> ModuleLayout {
    ModuleLayout {
        segments: vec![
            segment(0x000, 0x0000, 0x728, false),
            segment(0x730, 0x1730, 0x1d0, true),
            segment(0x900, 0x2900, 0x1f0, false),
            segment(0xaf0, 0x3af0, 0x050, false),
        ],
    }
}

#[test]
fn region_lookup_finds_the_mapping_or_nothing() {
    let regions = regions_of(PROBE_MAPS);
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
    let regions = regions_of(PROBE_MAPS);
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
        assert_eq!(location.path, PROBE);
    }
}

#[test]
fn memory_that_holds_no_bytes_of_a_segment_has_no_static_address() {
    let regions = regions_of(PROBE_MAPS);
    let layout = probe_layout();
    // 0x...a100 lies in the executable mapping, before the first byte of
    // code (the code segment starts at 0x1730). The page is mapped once
    // per segment, so the bytes there are a second copy of file offset
    // 0x100, which belongs to the first segment. The static listing has
    // nothing at 0x1100, and 0x100 would be the wrong place.
    assert_eq!(
        resolve(&regions, 0x560f_5d6c_a100, &layout),
        outside(0x560f_5d6c_a100, PROBE)
    );
    // Past the last byte the file holds for the last segment (0x3b40):
    // zero-filled memory, not file bytes.
    assert_eq!(
        resolve(&regions, 0x560f_5d6c_cb48, &layout),
        outside(0x560f_5d6c_cb48, PROBE)
    );
    // The last byte the file does hold for it.
    let location = resolve(&regions, 0x560f_5d6c_cb3f, &layout).expect("resolves");
    assert_eq!(location.static_address, 0x3b3f);
}

#[test]
fn addresses_without_a_file_or_a_mapping_say_so() {
    let regions = regions_of(PROBE_MAPS);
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
    // A table whose segments hold no file bytes places nothing.
    let empty = ModuleLayout {
        segments: vec![segment(0, 0, 0, false)],
    };
    assert_eq!(
        resolve(&regions, 0x560f_5d6c_a820, &empty),
        Err(ResolveError::NoLoadSegments)
    );
}

#[test]
fn a_layout_that_is_not_the_mapped_file_is_refused() {
    let regions = regions_of(PROBE_MAPS);
    // The probe's segment table against the libc mappings.
    let libc_code = 0x7f03_1162_8000_u64 + 0x1234;
    assert_eq!(
        resolve(&regions, libc_code, &probe_layout()),
        mismatch(libc_code, "/usr/lib/x86_64-linux-gnu/libc.so.6")
    );
    // A table whose only segment lies where the file has no mapping.
    let shifted = ModuleLayout {
        segments: vec![segment(0x5000, 0x40_0000, 0x100, true)],
    };
    assert_eq!(
        resolve(&regions, 0x560f_5d6c_a820, &shifted),
        mismatch(0x560f_5d6c_a820, PROBE)
    );
}

#[test]
fn an_instance_with_a_segment_missing_is_refused() {
    // The captured map without its first line: the mapping of the first
    // segment is gone, so nothing proves where the instance starts.
    let without_first: String = PROBE_MAPS.lines().skip(1).map(|line| format!("{line}\n")).collect();
    let regions = regions_of(&without_first);
    let layout = probe_layout();
    for runtime in [0x560f_5d6c_a820_u64, 0x560f_5d6c_b910, 0x560f_5d6c_cb00] {
        assert_eq!(resolve(&regions, runtime, &layout), mismatch(runtime, PROBE));
    }
}

// ---------------------------------------------------------------------
// lld with 64 KiB segment alignment, on the 4 KiB kernel
// (`clang -O1 -fuse-ld=lld -pie -Wl,-z,max-page-size=0x10000`; 64 KiB is
// lld's default for arm64). The kernel maps one 4 KiB page per segment
// and leaves the rest of each 64 KiB step unmapped.
//
//   LOAD 0x000000 0x00000 0x000848 R
//   LOAD 0x000850 0x10850 0x000270 R E
//   LOAD 0x000ac0 0x20ac0 0x0001f0 RW
//   LOAD 0x000cb0 0x30cb0 0x000070 RW
//   nm: ro_text 0x7a0, anchor 0x10940, relro_table 0x20ad0, data_word 0x30cc0
// ---------------------------------------------------------------------

const WIDE: &str = "/work/lld64k";

const WIDE_MAPS: &str = "\
55b0f2570000-55b0f2571000 r--p 00000000 fe:00 843842                     /work/lld64k
55b0f2580000-55b0f2581000 r-xp 00000000 fe:00 843842                     /work/lld64k
55b0f2590000-55b0f2591000 r--p 00000000 fe:00 843842                     /work/lld64k
55b0f25a0000-55b0f25a1000 rw-p 00000000 fe:00 843842                     /work/lld64k
55b11a32d000-55b11a34e000 rw-p 00000000 00:00 0                          [heap]
";

fn wide_layout() -> ModuleLayout {
    ModuleLayout {
        segments: vec![
            segment(0x000, 0x0_0000, 0x848, false),
            segment(0x850, 0x1_0850, 0x270, true),
            segment(0xac0, 0x2_0ac0, 0x1f0, false),
            segment(0xcb0, 0x3_0cb0, 0x070, false),
        ],
    }
}

#[test]
fn segments_with_unmapped_gaps_between_them_resolve() {
    let regions = regions_of(WIDE_MAPS);
    let layout = wide_layout();
    let cases = [
        (0x55b0_f258_0940_u64, 0x1_0940_u64, 0x940_u64), // anchor
        (0x55b0_f257_07a0, 0x0_07a0, 0x7a0),             // ro_text
        (0x55b0_f259_0ad0, 0x2_0ad0, 0xad0),             // relro_table
        (0x55b0_f25a_0cc0, 0x3_0cc0, 0xcc0),             // data_word
    ];
    for (runtime, expected, file_offset) in cases {
        let location = resolve(&regions, runtime, &layout).expect("resolves");
        assert_eq!(location.static_address, expected, "runtime {runtime:#x}");
        assert_eq!(location.load_bias, 0x55b0_f257_0000);
        assert_eq!(location.file_offset, file_offset);
        assert_eq!(location.path, WIDE);
    }
}

// ---------------------------------------------------------------------
// The same, linked at a fixed address (`-no-pie`).
//
//   LOAD 0x000000 0x200000 0x000768 R
//   LOAD 0x000770 0x210770 0x000260 R E
//   LOAD 0x0009d0 0x2209d0 0x0001b8 RW
//   LOAD 0x000b88 0x230b88 0x000068 RW
//   nm: ro_text 0x2006a0, anchor 0x210860, relro_table 0x2209e0,
//       data_word 0x230b98
// ---------------------------------------------------------------------

const FIXED_MAPS: &str = "\
00200000-00201000 r--p 00000000 fe:00 843844                             /work/lld64k-fixed
00210000-00211000 r-xp 00000000 fe:00 843844                             /work/lld64k-fixed
00220000-00221000 r--p 00000000 fe:00 843844                             /work/lld64k-fixed
00230000-00231000 rw-p 00000000 fe:00 843844                             /work/lld64k-fixed
01878000-01899000 rw-p 00000000 00:00 0                                  [heap]
";

#[test]
fn a_fixed_position_executable_has_bias_zero() {
    let regions = regions_of(FIXED_MAPS);
    let layout = ModuleLayout {
        segments: vec![
            segment(0x000, 0x20_0000, 0x768, false),
            segment(0x770, 0x21_0770, 0x260, true),
            segment(0x9d0, 0x22_09d0, 0x1b8, false),
            segment(0xb88, 0x23_0b88, 0x068, false),
        ],
    };
    // Runtime and static addresses are equal.
    let cases = [
        (0x21_0860_u64, 0x860_u64), // anchor
        (0x20_06a0, 0x6a0),         // ro_text
        (0x22_09e0, 0x9e0),         // relro_table
        (0x23_0b98, 0xb98),         // data_word
    ];
    for (address, file_offset) in cases {
        let location = resolve(&regions, address, &layout).expect("resolves");
        assert_eq!(location.static_address, address);
        assert_eq!(location.load_bias, 0);
        assert_eq!(location.file_offset, file_offset);
    }
}

// ---------------------------------------------------------------------
// GNU ld 2.42, position-independent (`clang -O1 -pie`). The program
// also maps its own file read-only from offset 0, as plain data: the
// last line of the map. That mapping was not made by the loader, and
// the bytes in it are not at their static addresses.
//
//   LOAD 0x000000 0x0000 0x0007e8 R
//   LOAD 0x001000 0x1000 0x00026d R E
//   LOAD 0x002000 0x2000 0x00013c R
//   LOAD 0x002db0 0x3db0 0x00029c RW
//   nm: anchor 0x11a0, ro_text 0x2040, relro_table 0x3dc0, data_word 0x4048
// ---------------------------------------------------------------------

const GNU: &str = "/work/gnu-copy";

const GNU_MAPS: &str = "\
56100302e000-56100302f000 r--p 00000000 fe:00 843846                     /work/gnu-copy
56100302f000-561003030000 r-xp 00001000 fe:00 843846                     /work/gnu-copy
561003030000-561003031000 r--p 00002000 fe:00 843846                     /work/gnu-copy
561003031000-561003032000 r--p 00002000 fe:00 843846                     /work/gnu-copy
561003032000-561003033000 rw-p 00003000 fe:00 843846                     /work/gnu-copy
56102fd2e000-56102fd4f000 rw-p 00000000 00:00 0                          [heap]
7f4249774000-7f4249779000 r--p 00000000 fe:00 843846                     /work/gnu-copy
";

fn gnu_layout() -> ModuleLayout {
    ModuleLayout {
        segments: vec![
            segment(0x0000, 0x0000, 0x7e8, false),
            segment(0x1000, 0x1000, 0x26d, true),
            segment(0x2000, 0x2000, 0x13c, false),
            segment(0x2db0, 0x3db0, 0x29c, false),
        ],
    }
}

#[test]
fn the_loaded_image_resolves_beside_a_data_copy_of_the_same_file() {
    let regions = regions_of(GNU_MAPS);
    let layout = gnu_layout();
    let cases = [
        (0x5610_0302_f1a0_u64, 0x11a0_u64, 0x11a0_u64), // anchor
        (0x5610_0303_0040, 0x2040, 0x2040),             // ro_text
        (0x5610_0303_1dc0, 0x3dc0, 0x2dc0),             // relro_table
        (0x5610_0303_2048, 0x4048, 0x3048),             // data_word
    ];
    for (runtime, expected, file_offset) in cases {
        let location = resolve(&regions, runtime, &layout).expect("resolves");
        assert_eq!(location.static_address, expected, "runtime {runtime:#x}");
        assert_eq!(location.load_bias, 0x5610_0302_e000);
        assert_eq!(location.file_offset, file_offset);
        assert_eq!(location.path, GNU);
    }
}

#[test]
fn a_data_copy_of_the_file_is_not_a_loaded_image() {
    let regions = regions_of(GNU_MAPS);
    let layout = gnu_layout();
    let copy = 0x7f42_4977_4000_u64;
    // File offsets of the bytes of data_word and of relro_table, and an
    // offset inside the symbol table, which is never loaded.
    for file_offset in [0x3048_u64, 0x2dc0, 0x3100, 0x11a0, 0x0] {
        let address = copy + file_offset;
        assert_eq!(
            resolve(&regions, address, &layout),
            mismatch(address, GNU),
            "file offset {file_offset:#x}"
        );
    }
}

// ---------------------------------------------------------------------
// The same program linked with lld 18 (`clang -O1 -fuse-ld=lld -pie`),
// again with a data copy of its own file as the last line.
//
//   LOAD 0x000000 0x0000 0x000848 R
//   LOAD 0x000850 0x1850 0x000270 R E
//   LOAD 0x000ac0 0x2ac0 0x0001f0 RW
//   LOAD 0x000cb0 0x3cb0 0x000070 RW
//   nm: ro_text 0x7a0, anchor 0x1940, relro_table 0x2ad0, data_word 0x3cc0
// ---------------------------------------------------------------------

const LLD_COPY: &str = "/work/lld-copy";

const LLD_COPY_MAPS: &str = "\
563c6ed23000-563c6ed24000 r--p 00000000 fe:00 843848                     /work/lld-copy
563c6ed24000-563c6ed25000 r-xp 00000000 fe:00 843848                     /work/lld-copy
563c6ed25000-563c6ed26000 r--p 00000000 fe:00 843848                     /work/lld-copy
563c6ed26000-563c6ed27000 rw-p 00000000 fe:00 843848                     /work/lld-copy
563c8574e000-563c8576f000 rw-p 00000000 00:00 0                          [heap]
7f0673b8f000-7f0673b91000 r--p 00000000 fe:00 843848                     /work/lld-copy
";

fn lld_copy_layout() -> ModuleLayout {
    ModuleLayout {
        segments: vec![
            segment(0x000, 0x0000, 0x848, false),
            segment(0x850, 0x1850, 0x270, true),
            segment(0xac0, 0x2ac0, 0x1f0, false),
            segment(0xcb0, 0x3cb0, 0x070, false),
        ],
    }
}

#[test]
fn a_data_copy_of_a_shared_page_layout_is_not_a_loaded_image() {
    let regions = regions_of(LLD_COPY_MAPS);
    let layout = lld_copy_layout();
    let anchor = resolve(&regions, 0x563c_6ed2_4940, &layout).expect("resolves");
    assert_eq!(anchor.static_address, 0x1940);
    assert_eq!(anchor.load_bias, 0x563c_6ed2_3000);
    let data = resolve(&regions, 0x563c_6ed2_6cc0, &layout).expect("resolves");
    assert_eq!(data.static_address, 0x3cc0);

    let copy = 0x7f06_73b8_f000_u64;
    // File offsets of the bytes of anchor, relro_table and data_word.
    for file_offset in [0x940_u64, 0xad0, 0xcc0, 0x7a0] {
        let address = copy + file_offset;
        assert_eq!(
            resolve(&regions, address, &layout),
            mismatch(address, LLD_COPY),
            "file offset {file_offset:#x}"
        );
    }
}

// ---------------------------------------------------------------------
// One shared library loaded twice into one process (`dlopen`, then
// `dlmopen` into a new namespace). The library is linked with lld
// (`clang -O1 -fuse-ld=lld -shared -fPIC`), so all eight mappings start
// at file offset 0, and the two instances touch.
//
//   LOAD 0x000000 0x0000 0x0004ec R
//   LOAD 0x0004f0 0x14f0 0x000110 R E
//   LOAD 0x000600 0x2600 0x0001b0 RW
//   LOAD 0x0007b0 0x37b0 0x000028 RW
//   nm: lib_anchor 0x15b0
//   the program printed: first=0x7f58c3ad35b0 second=0x7f58c3acf5b0
// ---------------------------------------------------------------------

const TWICE: &str = "/work/libtwice.so";

const TWICE_MAPS: &str = "\
7f58c3ace000-7f58c3acf000 r--p 00000000 fe:00 843852                     /work/libtwice.so
7f58c3acf000-7f58c3ad0000 r-xp 00000000 fe:00 843852                     /work/libtwice.so
7f58c3ad0000-7f58c3ad1000 r--p 00000000 fe:00 843852                     /work/libtwice.so
7f58c3ad1000-7f58c3ad2000 rw-p 00000000 fe:00 843852                     /work/libtwice.so
7f58c3ad2000-7f58c3ad3000 r--p 00000000 fe:00 843852                     /work/libtwice.so
7f58c3ad3000-7f58c3ad4000 r-xp 00000000 fe:00 843852                     /work/libtwice.so
7f58c3ad4000-7f58c3ad5000 r--p 00000000 fe:00 843852                     /work/libtwice.so
7f58c3ad5000-7f58c3ad6000 rw-p 00000000 fe:00 843852                     /work/libtwice.so
";

fn twice_layout() -> ModuleLayout {
    ModuleLayout {
        segments: vec![
            segment(0x000, 0x0000, 0x4ec, false),
            segment(0x4f0, 0x14f0, 0x110, true),
            segment(0x600, 0x2600, 0x1b0, false),
            segment(0x7b0, 0x37b0, 0x028, false),
        ],
    }
}

#[test]
fn two_touching_instances_of_one_file_each_have_their_own_bias() {
    let regions = regions_of(TWICE_MAPS);
    let layout = twice_layout();
    let first = resolve(&regions, 0x7f58_c3ad_35b0, &layout).expect("resolves");
    assert_eq!((first.static_address, first.load_bias), (0x15b0, 0x7f58_c3ad_2000));
    let second = resolve(&regions, 0x7f58_c3ac_f5b0, &layout).expect("resolves");
    assert_eq!((second.static_address, second.load_bias), (0x15b0, 0x7f58_c3ac_e000));
    assert_eq!(first.path, TWICE);
    // The first and the last byte of each instance.
    for (runtime, expected, bias) in [
        (0x7f58_c3ac_e000_u64, 0x0000_u64, 0x7f58_c3ac_e000_u64),
        (0x7f58_c3ad_17d7, 0x37d7, 0x7f58_c3ac_e000),
        (0x7f58_c3ad_2000, 0x0000, 0x7f58_c3ad_2000),
        (0x7f58_c3ad_57d7, 0x37d7, 0x7f58_c3ad_2000),
    ] {
        let location = resolve(&regions, runtime, &layout).expect("resolves");
        assert_eq!((location.static_address, location.load_bias), (expected, bias));
    }
    // Page padding in the executable mapping of the lower instance. The
    // bytes are a copy of file offset 0x100, and the segments would also
    // fit one page higher, where 0x100 would be the answer. The
    // permissions of the mappings say which fit is the loader's.
    assert_eq!(
        resolve(&regions, 0x7f58_c3ac_f100, &layout),
        outside(0x7f58_c3ac_f100, TWICE)
    );
}

#[test]
fn fits_that_the_permissions_cannot_tell_apart_are_refused() {
    // The same eight mappings, as they would read if the program had
    // made every one of them readable, writable and executable (edited:
    // the permission column is changed by hand, nothing else).
    let edited = TWICE_MAPS
        .replace("r--p", "rwxp")
        .replace("r-xp", "rwxp")
        .replace("rw-p", "rwxp");
    let regions = regions_of(&edited);
    let layout = twice_layout();
    assert_eq!(
        resolve(&regions, 0x7f58_c3ad_35b0, &layout),
        Err(ResolveError::AmbiguousLayout {
            address: 0x7f58_c3ad_35b0,
            path: TWICE.to_string(),
        })
    );
}

#[test]
fn an_image_whose_code_is_not_executable_does_not_resolve() {
    // The price of asking for executable code: the same mappings with
    // the execute permission taken away (edited by hand as above). No
    // answer, where a single instance could have been placed.
    let edited = TWICE_MAPS.replace("r-xp", "r--p");
    let regions = regions_of(&edited);
    assert_eq!(
        resolve(&regions, 0x7f58_c3ad_35b0, &twice_layout()),
        mismatch(0x7f58_c3ad_35b0, TWICE)
    );
    let edited = PROBE_MAPS.replace("r-xp 00000000 fe:00 688186", "r--p 00000000 fe:00 688186");
    let regions = regions_of(&edited);
    assert_eq!(
        resolve(&regions, 0x560f_5d6c_a820, &probe_layout()),
        mismatch(0x560f_5d6c_a820, PROBE)
    );
}

#[test]
fn one_instance_with_writable_code_and_executable_data_resolves() {
    // The probe's map as it would read after the program made its code
    // writable and its data executable (edited: the permission column is
    // changed by hand, nothing else). One fit exists, so it is taken.
    let edited = PROBE_MAPS
        .replace("r-xp 00000000 fe:00 688186", "rwxp 00000000 fe:00 688186")
        .replace("rw-p 00000000 fe:00 688186", "rwxp 00000000 fe:00 688186");
    let regions = regions_of(&edited);
    let location = resolve(&regions, 0x560f_5d6c_a820, &probe_layout()).expect("resolves");
    assert_eq!(location.static_address, 0x1820);
    let location = resolve(&regions, 0x560f_5d6c_cb00, &probe_layout()).expect("resolves");
    assert_eq!(location.static_address, 0x3b00);
}

// ---------------------------------------------------------------------
// The same library loaded once (`dlopen`), after which the program maps
// the first page of the library's file read-only, as data. The kernel
// placed that page directly below the library: the first line.
//
//   the program printed: anchor=0x7f086c1ba5b0 copy=0x7f086c1b8000
// ---------------------------------------------------------------------

const BELOW_MAPS: &str = "\
7f086c1b8000-7f086c1b9000 r--p 00000000 fe:00 843852                     /work/libtwice.so
7f086c1b9000-7f086c1ba000 r--p 00000000 fe:00 843852                     /work/libtwice.so
7f086c1ba000-7f086c1bb000 r-xp 00000000 fe:00 843852                     /work/libtwice.so
7f086c1bb000-7f086c1bc000 r--p 00000000 fe:00 843852                     /work/libtwice.so
7f086c1bc000-7f086c1bd000 rw-p 00000000 fe:00 843852                     /work/libtwice.so
";

#[test]
fn a_page_of_the_file_mapped_right_below_its_image_is_not_a_loaded_image() {
    let regions = regions_of(BELOW_MAPS);
    let layout = twice_layout();
    let anchor = resolve(&regions, 0x7f08_6c1b_a5b0, &layout).expect("resolves");
    assert_eq!((anchor.static_address, anchor.load_bias), (0x15b0, 0x7f08_6c1b_9000));
    // One page lower, the copy would hold the first segment and the
    // image's own mappings the other three, each one mapping too low:
    // the code segment would lie on a mapping that cannot be executed.
    let copy = 0x7f08_6c1b_8000_u64;
    for file_offset in [0x0_u64, 0x100, 0x4e0] {
        let address = copy + file_offset;
        assert_eq!(
            resolve(&regions, address, &layout),
            mismatch(address, TWICE),
            "file offset {file_offset:#x}"
        );
    }
}

// ---------------------------------------------------------------------
// lld with every segment on its own file pages
// (`clang -O1 -fuse-ld=lld -pie -Wl,-z,separate-loadable-segments`):
// each segment lies at the same distance from its file offset, as in
// the executables of some other toolchains. The program maps its own
// file twice more, whole: once readable and executable, once readable.
//
//   LOAD 0x000000 0x0000 0x000808 R
//   LOAD 0x001000 0x1000 0x000280 R E
//   LOAD 0x002000 0x2000 0x0001e0 RW
//   LOAD 0x003000 0x3000 0x000070 RW
//   nm: anchor 0x10f0, data_word 0x3010
//   the program printed: anchor=0x5634679ab0f0 data=0x5634679ad010
//                        plain=0x7ff55ccec000 exec=0x7ff55cce8000
// ---------------------------------------------------------------------

const EVEN: &str = "/work/even";

const EVEN_MAPS: &str = "\
5634679aa000-5634679ab000 r--p 00000000 fe:00 843877                     /work/even
5634679ab000-5634679ac000 r-xp 00001000 fe:00 843877                     /work/even
5634679ac000-5634679ad000 r--p 00002000 fe:00 843877                     /work/even
5634679ad000-5634679ae000 rw-p 00003000 fe:00 843877                     /work/even
5634960e5000-563496106000 rw-p 00000000 00:00 0                          [heap]
7ff55cce8000-7ff55ccec000 r-xp 00000000 fe:00 843877                     /work/even
7ff55ccec000-7ff55ccf0000 r--p 00000000 fe:00 843877                     /work/even
";

fn even_layout() -> ModuleLayout {
    ModuleLayout {
        segments: vec![
            segment(0x0000, 0x0000, 0x808, false),
            segment(0x1000, 0x1000, 0x280, true),
            segment(0x2000, 0x2000, 0x1e0, false),
            segment(0x3000, 0x3000, 0x070, false),
        ],
    }
}

#[test]
fn a_readable_copy_of_a_file_with_evenly_placed_segments_is_refused() {
    let regions = regions_of(EVEN_MAPS);
    let layout = even_layout();
    let anchor = resolve(&regions, 0x5634_679a_b0f0, &layout).expect("resolves");
    assert_eq!((anchor.static_address, anchor.load_bias), (0x10f0, 0x5634_679a_a000));
    let data = resolve(&regions, 0x5634_679a_d010, &layout).expect("resolves");
    assert_eq!(data.static_address, 0x3010);

    // Every segment's bytes are in the readable copy at the right
    // spacing. Its code segment cannot be executed there.
    let plain = 0x7ff5_5cce_c000_u64;
    for file_offset in [0x10f0_u64, 0x3010, 0x0] {
        let address = plain + file_offset;
        assert_eq!(
            resolve(&regions, address, &layout),
            mismatch(address, EVEN),
            "file offset {file_offset:#x}"
        );
    }
}

#[test]
fn an_executable_copy_of_such_a_file_reads_like_a_loaded_image() {
    // The known limit of the rule, pinned: nothing in the map tells
    // this copy from an image the loader mapped. The static address is
    // the one the file's bytes at that place have.
    let regions = regions_of(EVEN_MAPS);
    let exec = 0x7ff5_5cce_8000_u64;
    let location = resolve(&regions, exec + 0x10f0, &even_layout()).expect("resolves");
    assert_eq!(location.static_address, 0x10f0);
    assert_eq!(location.load_bias, exec);
    assert_eq!(location.file_offset, 0x10f0);
}

#[test]
fn a_table_with_more_segments_than_any_real_file_is_refused() {
    // Hand-built: 1,025 one-byte segments. Placing them all for every
    // candidate would take time that grows with the square of the count.
    let regions = regions_of(PROBE_MAPS);
    let layout = ModuleLayout {
        segments: (0..1025_u64)
            .map(|index| segment(index, index * 0x1000, 1, false))
            .collect(),
    };
    assert_eq!(
        resolve(&regions, 0x560f_5d6c_a820, &layout),
        Err(ResolveError::TooManySegments { count: 1025 })
    );
    // Segments with no bytes in the file do not count.
    let mut segments = probe_layout().segments;
    segments.extend((0..2000_u64).map(|index| segment(0, index, 0, false)));
    let location = resolve(&regions, 0x560f_5d6c_a820, &ModuleLayout { segments })
        .expect("resolves");
    assert_eq!(location.static_address, 0x1820);
}

// ---------------------------------------------------------------------
// The lld program again, with its file deleted while it ran.
// ---------------------------------------------------------------------

const GONE_MAPS: &str = "\
564ebb822000-564ebb823000 r--p 00000000 fe:00 843855                     /work/gone (deleted)
564ebb823000-564ebb824000 r-xp 00000000 fe:00 843855                     /work/gone (deleted)
564ebb824000-564ebb825000 r--p 00000000 fe:00 843855                     /work/gone (deleted)
564ebb825000-564ebb826000 rw-p 00000000 fe:00 843855                     /work/gone (deleted)
564ef61e8000-564ef6209000 rw-p 00000000 00:00 0                          [heap]
";

#[test]
fn a_mapping_of_a_deleted_file_is_reported_as_deleted() {
    // The path may by now name another file, so no segment table read
    // from it can be trusted for this mapping.
    let regions = regions_of(GONE_MAPS);
    assert_eq!(
        resolve(&regions, 0x564e_bb82_3940, &lld_copy_layout()),
        Err(ResolveError::FileDeleted {
            path: "/work/gone".to_string(),
        })
    );
}

#[test]
fn hand_built_regions_and_tables_do_not_panic() {
    let file = |start: u64, end: u64, offset: u64| MemoryRegion {
        start,
        end,
        permissions: Permissions {
            read: true,
            write: false,
            execute: false,
            shared: false,
        },
        offset,
        device: "fe:00".to_string(),
        inode: 9,
        backing: Backing::File("/work/odd".to_string()),
        deleted: false,
    };
    // A region that ends before it starts has no bytes.
    let inverted = file(0x2000, 0x1000, 0);
    assert_eq!(inverted.len(), 0);
    assert!(!inverted.contains(0x1800));

    // Offsets and sizes at the edge of the address space.
    let regions = vec![
        file(0x1000, 0x2000, u64::MAX - 0x10),
        file(u64::MAX - 0xfff, u64::MAX, 0),
    ];
    let layout = ModuleLayout {
        segments: vec![
            segment(u64::MAX - 0x10, 0x10, u64::MAX, true),
            segment(0, u64::MAX, 1, false),
            segment(0x10, 0, 0x20, false),
        ],
    };
    for address in [0x1000_u64, 0x1fff, u64::MAX - 1, u64::MAX - 0xfff, 0, u64::MAX] {
        let _ = resolve(&regions, address, &layout);
    }
}

// ---------------------------------------------------------------------
// The load bias of every instance, without an address to start from.
// ---------------------------------------------------------------------

fn first_mapping_of<'a>(regions: &'a [MemoryRegion], path: &str) -> &'a MemoryRegion {
    regions
        .iter()
        .find(|region| region.file_path() == Some(path))
        .expect("the file is mapped")
}

#[test]
fn a_loaded_image_has_one_bias_whichever_mapping_of_its_file_is_asked() {
    // The image and a data copy of the same file: the copy adds no bias,
    // and asking through the copy gives the image's.
    let regions = regions_of(GNU_MAPS);
    for region in regions.iter().filter(|region| region.file_path() == Some(GNU)) {
        assert_eq!(
            load_biases(&regions, region, &gnu_layout()),
            [0x5610_0302_e000],
            "asked through {:#x}",
            region.start
        );
    }
    let regions = regions_of(LLD_COPY_MAPS);
    assert_eq!(
        load_biases(&regions, first_mapping_of(&regions, LLD_COPY), &lld_copy_layout()),
        [0x563c_6ed2_3000]
    );
}

#[test]
fn two_instances_of_one_file_have_two_biases_in_ascending_order() {
    let regions = regions_of(TWICE_MAPS);
    assert_eq!(
        load_biases(&regions, first_mapping_of(&regions, TWICE), &twice_layout()),
        [0x7f58_c3ac_e000, 0x7f58_c3ad_2000]
    );
    // Where the permissions cannot tell the fits apart (the edited map
    // of the test above), no bias other than the two real ones comes
    // out.
    let edited = TWICE_MAPS
        .replace("r--p", "rwxp")
        .replace("r-xp", "rwxp")
        .replace("rw-p", "rwxp");
    let regions = regions_of(&edited);
    for bias in load_biases(&regions, first_mapping_of(&regions, TWICE), &twice_layout()) {
        assert!(
            [0x7f58_c3ac_e000, 0x7f58_c3ad_2000].contains(&bias),
            "{bias:#x}"
        );
    }
}

#[test]
fn a_file_that_is_not_loaded_as_an_image_has_no_bias() {
    // A layout that is not the mapped file's.
    let regions = regions_of(GNU_MAPS);
    assert!(load_biases(&regions, first_mapping_of(&regions, GNU), &twice_layout()).is_empty());
    // No segment with bytes in the file.
    assert!(
        load_biases(
            &regions,
            first_mapping_of(&regions, GNU),
            &ModuleLayout::default()
        )
        .is_empty()
    );
    // Memory with no file: a table that would fit the heap gives nothing.
    let heap = regions
        .iter()
        .find(|region| region.backing == Backing::Heap)
        .expect("the capture has a heap");
    let fits_the_heap = ModuleLayout {
        segments: vec![segment(0, 0, 0x100, false)],
    };
    assert!(load_biases(&regions, heap, &fits_the_heap).is_empty());
    // A deleted file.
    let deleted = GNU_MAPS.replace("/work/gnu-copy\n", "/work/gnu-copy (deleted)\n");
    let regions = regions_of(&deleted);
    assert!(load_biases(&regions, first_mapping_of(&regions, GNU), &gnu_layout()).is_empty());
}
