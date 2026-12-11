//! Stack frames of a strace built with libdw, recorded from a real run
//! (`fixtures/strace-6.8/libdw`, see its README).
//!
//! libdw prints the address of a frame as the file states it (the one `nm`
//! gives), where libunwind prints the offset in the file. The program is
//! linked at 0x400000, so the two differ by 0x400000.

use damsel_observe::strace::{FrameAddresses, ParseLimits};
use damsel_observe::strace_run::read_logs;
use damsel_observe::{
    LoadSegment, ModuleImage, ModuleLayout, SymbolIndex, TraceFile, TraceFileLoader, TraceReport,
    build_trace_report,
};
use std::path::{Path, PathBuf};

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/strace-6.8")
        .join(path)
}

const PROGRAM: &str = "/work/flipnp";

/// The program: the segments of `readelf -l` and the symbols of
/// `nm -S`.
fn program_image() -> ModuleImage {
    let segment = |address: u64, file_offset: u64, file_size: u64, executable: bool| LoadSegment {
        address,
        file_offset,
        file_size,
        executable,
    };
    ModuleImage {
        layout: ModuleLayout {
            segments: vec![
                segment(0x400000, 0x0, 0x7c0, false),
                segment(0x401000, 0x1000, 0x445, true),
                segment(0x402000, 0x2000, 0x154, false),
                segment(0x403df8, 0x2df8, 0x27e, false),
            ],
        },
        symbols: SymbolIndex::from_entries(
            [
                (0x4011b0, 0x26, "_start".to_string()),
                (0x401296, 0x62, "worker".to_string()),
                (0x4012f8, 0x71, "unpack_and_run".to_string()),
                (0x401369, 0xcd, "main".to_string()),
            ],
            [(0x401000, 0x401445)],
        ),
        build_id: None,
    }
}

struct OneFile;

impl TraceFileLoader for OneFile {
    fn load(&mut self, path: &str) -> TraceFile {
        if path == PROGRAM {
            TraceFile {
                state: "read",
                detail: None,
                image: Some(program_image()),
                changed_us: None,
            }
        } else {
            TraceFile {
                state: "deleted",
                detail: Some(format!("{path} is not here")),
                image: None,
                changed_us: None,
            }
        }
    }
}

fn report(addresses: FrameAddresses) -> TraceReport {
    let mut log = read_logs(&fixture("libdw/t"), ParseLimits::default()).expect("libdw logs");
    assert_eq!(log.unknown_lines, 0, "{:?}", log.unknown_examples);
    log.frame_addresses = addresses;
    build_trace_report(log, &mut OneFile)
}

#[test]
fn frames_of_a_libdw_strace_land_at_the_addresses_nm_gives() {
    let report = report(FrameAddresses::StaticAddress);
    let module = report
        .modules
        .iter()
        .find(|module| module.path == PROGRAM)
        .expect("the program is a module");
    assert_eq!(module.state, "read", "{module:?}");
    assert!(module.frames > 0);
    let mut placed = 0;
    let mut functions = std::collections::BTreeSet::new();
    for event in &report.events {
        for frame in &event.frames {
            if frame.module.as_deref() != Some(PROGRAM) {
                continue;
            }
            // The address in the brackets is the static address.
            assert_eq!(frame.static_address, Some(frame.value), "{frame:?}");
            assert!(frame.unresolved.is_none(), "{frame:?}");
            let function = &report.functions[frame.function.expect("a function") as usize];
            // `name+0x2e` of strace is `nm`'s address of the name plus
            // 0x2e.
            let text = frame.tool_symbol().expect("a symbol");
            let (_, offset) = text.split_once("+0x").expect("a symbol with an offset");
            let offset = u64::from_str_radix(offset, 16).expect("hex offset");
            assert_eq!(function.address + offset, frame.value, "{frame:?}");
            functions.insert((function.name.clone().expect("name"), function.address));
            placed += 1;
        }
    }
    assert!(placed >= 20, "{placed} frames placed");
    let expected = [
        ("_start", 0x4011b0),
        ("main", 0x401369),
        ("unpack_and_run", 0x4012f8),
        ("worker", 0x401296),
    ];
    for (name, address) in expected {
        assert!(
            functions.contains(&(name.to_string(), address)),
            "{name} at {address:#x} not among {functions:?}"
        );
    }
    // The names strace printed agree with the file.
    assert_eq!(module.tool_symbols_absent, 0);
}

#[test]
fn the_same_frames_read_as_offsets_in_the_file_are_in_no_segment() {
    // What a log of libdw gets when it is taken for one of libunwind in a
    // file whose text address is not its offset.
    let report = report(FrameAddresses::FileOffset);
    let module = report
        .modules
        .iter()
        .find(|module| module.path == PROGRAM)
        .expect("the program is a module");
    assert_eq!(module.state, "mismatch", "{module:?}");
    // The way out is named.
    let detail = module.detail.clone().unwrap_or_default();
    assert!(detail.contains("--unwinder libdw"), "{detail}");
}

#[test]
fn a_frame_just_after_the_last_byte_of_the_text_is_placed() {
    // A program whose last instruction is `syscall`: the innermost frame
    // is the address after it, 0x401000 + 0x445.
    let dir = std::env::temp_dir().join(format!("damsel-libdw-end-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(
        dir.join("t.1"),
        format!("1900000000.000100 getpid() = 1 <0.000010>\n > {PROGRAM}() [0x401445]\n"),
    )
    .expect("log");
    let mut log = read_logs(&dir.join("t"), ParseLimits::default()).expect("logs");
    log.frame_addresses = FrameAddresses::StaticAddress;
    let report = build_trace_report(log, &mut OneFile);
    let _ = std::fs::remove_dir_all(&dir);
    let frame = &report.events[0].frames[0];
    assert_eq!(frame.static_address, Some(0x401445), "{frame:?}");
    assert!(frame.unresolved.is_none(), "{frame:?}");
    let module = report
        .modules
        .iter()
        .find(|module| module.path == PROGRAM)
        .expect("module");
    assert_eq!(module.state, "read", "{module:?}");
}
