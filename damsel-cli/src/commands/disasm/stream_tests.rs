//! The streamed listing of a whole section against the whole-window listing
//! it replaces.
//!
//! A faster listing has no new behaviour of its own to test. What is pinned
//! here is that it prints the bytes of the path it replaces: the same request
//! is answered once through `write_disasm`, which streams when it can, and
//! once by decoding the whole window (`execute_disassembly`) and writing it
//! in one piece. The whole-window path stays in the product for the requests
//! that cannot be streamed, so the reference is real code.

use super::*;
use damsel_core::{
    Architecture, BinaryFormat, DyldMetadata, Endianness, ObjcMetadata, Platform, Section,
    SliceInfo,
};
use damsel_macho::AnnotationIndex;
use std::ops::Range;
use std::path::{Path, PathBuf};

const SECTION: &str = "__text";

/// Which comments a line carries and whether the analysis follows. The same
/// sets as `RENDER_VARIANTS` in `tests/cli_text_stdout.rs`.
#[derive(Debug, Clone, Copy)]
struct Flags {
    no_annotations: bool,
    show_references: bool,
    show_values: bool,
    analysis: bool,
}

impl Flags {
    const fn new(
        no_annotations: bool,
        show_references: bool,
        show_values: bool,
        analysis: bool,
    ) -> Self {
        Self {
            no_annotations,
            show_references,
            show_values,
            analysis,
        }
    }

    /// Value flow and the analysis read the whole window.
    fn needs_the_whole_window(self) -> bool {
        self.show_values || self.analysis
    }
}

const RENDER_VARIANTS: &[Flags] = &[
    Flags::new(false, false, false, false),
    Flags::new(true, false, false, false),
    Flags::new(false, true, false, false),
    Flags::new(false, false, true, false),
    Flags::new(false, true, true, false),
    Flags::new(true, true, true, false),
    Flags::new(false, false, false, true),
    Flags::new(false, true, true, true),
];

const FORMATS: &[output::OutputSettings] = &[
    output::OutputSettings {
        format: output::OutputFormat::Text,
        pretty: false,
    },
    output::OutputSettings {
        format: output::OutputFormat::Json,
        pretty: false,
    },
    output::OutputSettings {
        format: output::OutputFormat::Json,
        pretty: true,
    },
];

/// Chunk sizes of 1, 3 and 1,024 instructions on 1, 2 and 5 threads. One
/// instruction per chunk puts every row at a chunk edge; five threads make
/// rounds that end inside the listing.
fn tunings() -> Vec<StreamTuning> {
    let mut tunings = Vec::new();
    for chunk_instructions in [1, 3, 1024] {
        for workers in [1, 2, 5] {
            tunings.push(StreamTuning {
                chunk_instructions,
                workers,
            });
        }
    }
    tunings
}

fn section_target(section: &str) -> DisasmFlagArgs {
    DisasmFlagArgs {
        symbol: None,
        swift_symbol: None,
        addr: None,
        section: Some(section.to_string()),
        objc_owner: None,
        objc_selector: None,
        objc_method_kind: None,
        count: None,
        limit: None,
        bytes: None,
        from: None,
        to: None,
    }
}

fn request(target: DisasmFlagArgs, flags: Flags) -> DisasmRequest {
    DisasmRequest {
        target,
        no_annotations: flags.no_annotations,
        show_references: flags.show_references,
        show_values: flags.show_values,
        analysis: flags.analysis,
    }
}

/// What one request wrote and whether it was streamed, or the error text.
#[derive(Debug)]
struct Listing {
    streamed: bool,
    bytes: Vec<u8>,
}

fn error_text(error: DisasmWriteError) -> String {
    match error {
        DisasmWriteError::Command(error) => error.to_string(),
        DisasmWriteError::Write(error) => format!("write error: {error}"),
    }
}

/// The request as the command answers it.
fn listing(
    image: &BinaryImage,
    target: DisasmFlagArgs,
    flags: Flags,
    settings: &output::OutputSettings,
    tuning: StreamTuning,
) -> Result<Listing, String> {
    let mut bytes = Vec::new();
    let listing = write_disasm(&mut bytes, image, request(target, flags), settings, tuning)
        .map_err(error_text)?;
    Ok(Listing {
        streamed: matches!(listing, DisasmListing::Streamed),
        bytes,
    })
}

/// The request decoded as one window and written in one piece.
fn whole_window_bytes(
    image: &BinaryImage,
    target: DisasmFlagArgs,
    flags: Flags,
    settings: &output::OutputSettings,
) -> Result<Vec<u8>, String> {
    let execution = execute_disassembly(
        image,
        target,
        !flags.no_annotations,
        flags.show_values || flags.analysis,
    )
    .map_err(|error| error.to_string())?;
    let analysis = flags.analysis.then(|| {
        analyze_disassembly_with_image(
            image,
            execution.target.clone(),
            execution.start_address,
            execution.end_address,
            &execution.instructions,
        )
    });
    let view = match &analysis {
        Some(analysis) => execution.view_with_analysis(analysis),
        None => execution.view(),
    };
    let render_options = output::DisassemblyRenderOptions {
        include_annotations: !flags.no_annotations,
        include_references: flags.show_references,
        include_values: flags.show_values,
    };
    let mut bytes = Vec::new();
    output::write_disassembly(&mut bytes, &view, render_options, settings)
        .expect("write to memory");
    // The whole-window path writes its JSON rows one at a time too. Its
    // bytes must be the answer rendered from one value tree, which is how
    // it was printed before.
    if settings.format == output::OutputFormat::Json {
        let mut tree =
            output::render_disassembly_json_as_one_tree(&view, render_options, settings.pretty);
        tree.push('\n');
        assert!(
            bytes == tree.as_bytes(),
            "{flags:?} {settings:?}: the JSON written in parts differs from the rendered tree\n\
             in parts: {}\ntree: {}",
            first_difference(&bytes, tree.as_bytes()),
            first_difference(tree.as_bytes(), &bytes),
        );
    }
    Ok(bytes)
}

/// What the comparison of one image covered.
#[derive(Debug, Default)]
struct Compared {
    /// Listings that were streamed and equal to the whole-window listing.
    streamed: usize,
    /// Listings of requests that need the whole window.
    whole_window: usize,
    /// Requests that fail, with the same error on both paths.
    failed: usize,
}

/// Compares the listing of `section` on both paths for every flag set,
/// format and tuning. `streams` says whether the image is one the streamed
/// path takes at all.
fn assert_section_listings_match(context: &str, image: &BinaryImage, streams: bool) -> Compared {
    let mut compared = Compared::default();
    for flags in RENDER_VARIANTS {
        for settings in FORMATS {
            let expected = whole_window_bytes(image, section_target(SECTION), *flags, settings);
            // A request that needs the whole window does not depend on the
            // tuning; one tuning shows which path it takes.
            let tunings = if flags.needs_the_whole_window() {
                vec![StreamTuning::for_host()]
            } else {
                tunings()
            };
            for tuning in tunings {
                let context = format!("{context} {flags:?} {settings:?} {tuning:?}");
                let actual = listing(image, section_target(SECTION), *flags, settings, tuning);
                match (&expected, actual) {
                    (Ok(expected), Ok(actual)) => {
                        // The bytes first: the message of a failure would
                        // otherwise hide a difference behind the path taken.
                        assert!(
                            actual.bytes == *expected,
                            "{context}: the listing differs from the whole-window listing\n\
                             streamed: {}\nwhole window: {}",
                            first_difference(&actual.bytes, expected),
                            first_difference(expected, &actual.bytes),
                        );
                        let should_stream = streams && !flags.needs_the_whole_window();
                        assert_eq!(
                            actual.streamed,
                            should_stream,
                            "{context}: the streamed path was {}taken",
                            if actual.streamed { "" } else { "not " }
                        );
                        if actual.streamed {
                            compared.streamed += 1;
                        } else {
                            compared.whole_window += 1;
                        }
                    }
                    (Err(expected), Err(actual)) => {
                        assert_eq!(&actual, expected, "{context}: error");
                        compared.failed += 1;
                    }
                    (expected, actual) => {
                        panic!("{context}: whole window {expected:?}, command {actual:?}")
                    }
                }
            }
        }
    }
    compared
}

/// The line (or, for one long line, the neighbourhood) of `bytes` at the
/// first byte that differs from `other`.
fn first_difference(bytes: &[u8], other: &[u8]) -> String {
    let at = bytes
        .iter()
        .zip(other)
        .position(|(left, right)| left != right)
        .unwrap_or(bytes.len().min(other.len()));
    let start = bytes[..at]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1)
        .max(at.saturating_sub(120));
    let end = (at + 120).min(bytes.len());
    format!(
        "byte {at} of {}: {:?}",
        bytes.len(),
        String::from_utf8_lossy(&bytes[start..end])
    )
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// Every file under `fixtures/bin`, sorted.
fn fixture_files() -> Vec<PathBuf> {
    fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read fixture directory") {
            let path = entry.expect("fixture entry").path();
            if path.is_dir() {
                walk(&path, files);
            } else {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(&repo_root().join("fixtures/bin"), &mut files);
    files.sort();
    files
}

#[test]
fn streamed_disassembly_matches_the_whole_window_on_every_fixture() {
    let mut images = 0;
    let mut total = Compared::default();
    for path in fixture_files() {
        // The malformed fixtures and the files that are not binaries do not
        // load; there is nothing to list then.
        let Ok(image) = load_image(path.clone()) else {
            continue;
        };
        let name = path
            .strip_prefix(repo_root())
            .expect("fixture under the repository")
            .display()
            .to_string();
        let compared = assert_section_listings_match(&name, &image, true);
        if compared.streamed > 0 {
            images += 1;
        }
        total.streamed += compared.streamed;
        total.whole_window += compared.whole_window;
        total.failed += compared.failed;
    }
    // The comparison is empty if the fixtures stop loading or no listing
    // takes the streamed path.
    assert!(images >= 15, "{images} fixtures were streamed");
    assert!(total.streamed >= images * 81, "{total:?}");
    assert!(total.whole_window >= images * 15, "{total:?}");
}

/// A text line is written part by part. It must be the address, the opcode
/// and the instruction as `DecodedInstruction::render` prints it, followed
/// by the annotations after ` ; `, joined by ` | `. (The words of a
/// reference and of a recovered value are pinned by the snapshots and by
/// `tests/cli_text_stdout.rs`.)
#[test]
fn streamed_disassembly_text_lines_are_the_rendered_instructions() {
    let (mut lines, mut with_operands, mut with_comments) = (0, 0, 0);
    for path in fixture_files() {
        let Ok(image) = load_image(path) else {
            continue;
        };
        for flags in [RENDER_VARIANTS[0], RENDER_VARIANTS[1]] {
            let Ok(execution) = execute_disassembly(
                &image,
                section_target(SECTION),
                !flags.no_annotations,
                false,
            ) else {
                continue;
            };
            let mut expected = String::new();
            for instruction in &execution.instructions {
                let comments: Vec<String> = instruction
                    .annotations
                    .iter()
                    .map(ToString::to_string)
                    .collect();
                assert!(flags.no_annotations <= comments.is_empty());
                expected.push_str(&format!(
                    "{:>#18x}  {:08x}  {}",
                    instruction.address,
                    instruction.opcode,
                    instruction.render()
                ));
                if !comments.is_empty() {
                    expected.push_str(" ; ");
                    expected.push_str(&comments.join(" | "));
                    with_comments += 1;
                }
                expected.push('\n');
                lines += 1;
                if instruction.operands.len() > 1 {
                    with_operands += 1;
                }
            }
            for tuning in [StreamTuning::for_host(), SMALL_ROUNDS] {
                let listed = listing(&image, section_target(SECTION), flags, &text(), tuning)
                    .expect("listing");
                let listed = String::from_utf8(listed.bytes).expect("utf8 listing");
                let (_header, rows) = listed.split_once('\n').expect("header line");
                assert!(rows == expected, "{flags:?} {tuning:?}: lines differ");
            }
        }
    }
    // The comparison is empty if the fixtures stop loading.
    assert!(lines > 5_000, "{lines} lines");
    assert!(with_operands > 2_000, "{with_operands} lines with operands");
    assert!(with_comments > 500, "{with_comments} lines with comments");
}

const TEXT_ADDRESS: u64 = 0x1_0000_4000;

const NOP: u32 = 0xd503_201f;
const RET: u32 = 0xd65f_03c0;
/// A word that is no arm64 instruction; it is listed as `.inst`.
const UNDECODABLE: u32 = 0xffff_ffff;

/// `bl` to the instruction `rows` rows further on (or back).
fn bl(rows: i32) -> u32 {
    0x9400_0000 | (rows as u32 & 0x03ff_ffff)
}

/// `b` to the instruction `rows` rows further on (or back).
fn b(rows: i32) -> u32 {
    0x1400_0000 | (rows as u32 & 0x03ff_ffff)
}

fn code(words: &[u32], tail: &[u8]) -> Vec<u8> {
    let mut bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    bytes.extend_from_slice(tail);
    bytes
}

fn symbol_at_row(name: &str, row: usize) -> Symbol {
    Symbol {
        name: name.to_string(),
        address: TEXT_ADDRESS + 4 * row as u64,
        size: 0,
        kind: SymbolKind::Text,
        defined: true,
        global: true,
        weak: false,
        section: Some(SECTION.to_string()),
    }
}

/// An image with one text section that holds `code` at `address`.
fn built_image(
    architecture: Architecture,
    address: u64,
    code: Vec<u8>,
    symbols: Vec<Symbol>,
) -> BinaryImage {
    let size = code.len() as u64;
    BinaryImage::from_memory_bytes(
        Some("streamed-disassembly-test".to_string()),
        BinaryFormat::MachO,
        architecture,
        Endianness::Little,
        None,
        Some(Platform::unknown("macos")),
        SliceInfo {
            offset: 0,
            size,
            is_universal: false,
            cpu_subtype: 0,
        },
        vec![],
        vec![Section {
            segment_name: "__TEXT".to_string(),
            name: SECTION.to_string(),
            address,
            size,
            file_offset: Some(0),
            file_size: size,
            kind: "Text".to_string(),
            executable: true,
        }],
        symbols,
        vec![],
        vec![],
        ObjcMetadata::default(),
        DyldMetadata::default(),
        code.into(),
    )
}

/// 2,051 instructions and a tail of three bytes: more than two chunks of
/// 1,024, with a last chunk that is not full for any of the chunk sizes.
/// Words that do not decode stand at both sides of the chunk edges (rows 2
/// and 3, 1,023 and 1,024), next to each other (1,500 and 1,501), at the
/// first and at the last row. Symbols stand on first rows of chunks (rows 3,
/// 6 and 1,024 and 2,048) and elsewhere, and branches point at them, so the
/// first row of a chunk carries annotations of its own.
fn long_code() -> (Vec<u8>, Vec<Symbol>) {
    const ROWS: usize = 2051;
    let mut words = vec![NOP; ROWS];
    for row in (0..ROWS).step_by(7) {
        words[row] = RET;
    }
    for row in [0, 2, 3, 1023, 1024, 1500, 1501, ROWS - 1] {
        words[row] = UNDECODABLE;
    }
    // Calls and branches to the symbols below, from first rows of chunks and
    // from other rows.
    words[6] = bl(1024 - 6);
    words[9] = b(-3);
    words[1025] = bl(2048 - 1025);
    words[2048] = bl(6 - 2048);
    words[2049] = b(1500 - 2049);
    let symbols = vec![
        symbol_at_row("_at_row_3", 3),
        symbol_at_row("_at_row_6", 6),
        symbol_at_row("_at_row_7", 7),
        symbol_at_row("_at_row_1024", 1024),
        symbol_at_row("_also_at_row_1024", 1024),
        symbol_at_row("_at_row_1500", 1500),
        symbol_at_row("_at_row_2048", 2048),
    ];
    (code(&words, &[0x1f, 0x20, 0x03]), symbols)
}

fn long_image(architecture: Architecture) -> BinaryImage {
    let (code, symbols) = long_code();
    built_image(architecture, TEXT_ADDRESS, code, symbols)
}

fn text() -> output::OutputSettings {
    FORMATS[0]
}

fn plain() -> Flags {
    RENDER_VARIANTS[0]
}

#[test]
fn streamed_disassembly_matches_the_whole_window_on_built_sections() {
    let (long, symbols) = long_code();
    // The built section holds what the comment on `long_code` says it does.
    let listed = String::from_utf8(
        whole_window_bytes(
            &long_image(Architecture::Arm64),
            section_target(SECTION),
            plain(),
            &text(),
        )
        .expect("whole-window listing"),
    )
    .expect("utf8 listing");
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(
        lines[0],
        "target: __TEXT:__text start=0x100004000 end=0x10000600c bytes=0x200c decoded=0x200c \
         instructions=2051 stop=DecodeHalt"
    );
    assert_eq!(lines.len(), 2052);
    for row in [0, 2, 3, 1023, 1024, 1500, 1501, 2050] {
        assert!(
            lines[row + 1].contains(".inst"),
            "row {row}: {}",
            lines[row + 1]
        );
    }
    assert!(lines[1].contains("range start"), "{}", lines[1]);
    assert_eq!(listed.matches("range start").count(), 1);
    for (row, name) in [
        (3, "_at_row_3"),
        (1024, "_at_row_1024"),
        (2048, "_at_row_2048"),
    ] {
        assert!(
            lines[row + 1].contains(name),
            "row {row}: {}",
            lines[row + 1]
        );
    }
    assert!(lines[7].contains("_at_row_1024"), "{}", lines[7]);

    let nop = NOP.to_le_bytes();
    let sections: Vec<(&str, Vec<u8>)> = vec![
        ("no byte", Vec::new()),
        ("1 byte", nop[..1].to_vec()),
        ("2 bytes", nop[..2].to_vec()),
        ("3 bytes", nop[..3].to_vec()),
        ("1 instruction", code(&[RET], &[])),
        ("1 undecodable word", code(&[UNDECODABLE], &[])),
        ("1 instruction and 1 byte", code(&[NOP], &nop[..1])),
        ("1 instruction and 2 bytes", code(&[NOP], &nop[..2])),
        ("3 instructions", code(&[NOP, UNDECODABLE, RET], &[])),
        ("4 instructions and 3 bytes", code(&[NOP; 4], &nop[..3])),
        ("1,024 instructions", code(&[NOP; 1024], &[])),
        ("1,025 instructions", code(&[NOP; 1025], &[])),
        ("only undecodable words", code(&[UNDECODABLE; 7], &[])),
        ("2,051 instructions and 3 bytes", long),
    ];
    for (index, (name, code)) in sections.iter().enumerate() {
        // The two architectures differ in nothing but the name here, so the
        // sections alternate between them.
        let architecture = if index % 2 == 0 {
            Architecture::Arm64
        } else {
            Architecture::Arm64e
        };
        let image = built_image(architecture, TEXT_ADDRESS, code.clone(), symbols.clone());
        let context = format!("{architecture} section of {name}");
        let compared = assert_section_listings_match(&context, &image, true);
        // 3 flag sets, 3 formats and 9 tunings are streamed; 5 flag sets in
        // 3 formats need the whole window.
        assert_eq!(compared.streamed, 81, "{context}");
        assert_eq!(compared.whole_window, 15, "{context}");
    }
}

/// An x86-64 instruction has no fixed size, so a chunk boundary is not an
/// instruction boundary there. Such an image keeps the whole-window path,
/// whatever that path does with it.
#[test]
fn streamed_disassembly_is_not_used_for_an_x86_64_image() {
    let image = long_image(Architecture::X86_64);
    let compared = assert_section_listings_match("x86-64 section", &image, false);
    assert_eq!(compared.streamed, 0);
    assert_eq!(compared.whole_window + compared.failed, 96);
}

/// Only a whole section is streamed. A limit, a window or another kind of
/// target is resolved by the decoder and keeps the whole-window path; so
/// does a section that wraps around the end of the address space.
#[test]
fn streamed_disassembly_is_used_for_a_whole_section_only() {
    let image = long_image(Architecture::Arm64);
    let streamed = |target: DisasmFlagArgs| {
        let actual = listing(
            &image,
            target.clone(),
            plain(),
            &text(),
            StreamTuning::for_host(),
        )
        .expect("listing");
        let expected =
            whole_window_bytes(&image, target, plain(), &text()).expect("whole-window listing");
        assert!(actual.bytes == expected, "the listing differs");
        actual.streamed
    };
    let section = || section_target(SECTION);
    assert!(streamed(section()));
    assert!(streamed(section_target("__TEXT:__text")));
    assert!(!streamed(DisasmFlagArgs {
        limit: Some(4),
        ..section()
    }));
    assert!(!streamed(DisasmFlagArgs {
        count: Some(300),
        ..section()
    }));
    assert!(!streamed(DisasmFlagArgs {
        count: Some(1_000_000),
        ..section()
    }));
    assert!(!streamed(DisasmFlagArgs {
        bytes: Some(64),
        ..section()
    }));
    assert!(!streamed(DisasmFlagArgs {
        from: Some(TEXT_ADDRESS),
        ..section()
    }));
    assert!(!streamed(DisasmFlagArgs {
        from: Some(TEXT_ADDRESS + 8),
        to: Some(TEXT_ADDRESS + 64),
        ..section()
    }));
    assert!(!streamed(DisasmFlagArgs {
        to: Some(TEXT_ADDRESS + 64),
        ..section()
    }));
    assert!(!streamed(DisasmFlagArgs {
        section: None,
        addr: Some(TEXT_ADDRESS),
        ..section()
    }));
    assert!(!streamed(DisasmFlagArgs {
        section: None,
        symbol: Some("_at_row_6".to_string()),
        ..section()
    }));

    // The last instruction of this section ends at the top of the address
    // space, and one more byte follows.
    let wrapping = built_image(
        Architecture::Arm64,
        u64::MAX - 7,
        code(&[NOP, RET], &[0x1f]),
        Vec::new(),
    );
    let compared = assert_section_listings_match("wrapping section", &wrapping, false);
    assert_eq!(compared.streamed, 0);
}

/// An error that the whole-window path reports before it prints anything is
/// reported the same way, and nothing is written.
#[test]
fn streamed_disassembly_reports_request_errors_before_any_output() {
    let image = long_image(Architecture::Arm64);
    for (target, code) in [
        (section_target("__nowhere"), "section_not_found"),
        (
            DisasmFlagArgs {
                count: Some(0),
                ..section_target(SECTION)
            },
            "invalid_args",
        ),
    ] {
        let mut bytes = Vec::new();
        let error = write_disasm(
            &mut bytes,
            &image,
            request(target.clone(), plain()),
            &text(),
            StreamTuning::for_host(),
        )
        .err()
        .map(error_text)
        .expect("the request fails");
        assert!(error.starts_with(code), "{error}");
        assert!(bytes.is_empty());
        assert_eq!(
            whole_window_bytes(&image, target, plain(), &text()),
            Err(error)
        );
    }
}

/// The decoder of the long image, and its stream.
fn long_stream(image: &BinaryImage) -> SectionStream {
    let plan = plan_disassembly(image, section_target(SECTION)).expect("plan");
    SectionStream::for_plan(image, &plan, false).expect("a whole arm64 section is streamed")
}

/// Runs the stream of the long image with `decode` in place of the decoder:
/// what was written, and the result.
fn write_with_decoder(
    image: &BinaryImage,
    settings: &output::OutputSettings,
    tuning: StreamTuning,
    decode: &ChunkDecoder<'_>,
) -> (Vec<u8>, Result<(), String>) {
    let mut bytes = Vec::new();
    let result = long_stream(image)
        .write(
            &mut bytes,
            decode,
            output::DisassemblyRenderOptions {
                include_annotations: true,
                include_references: false,
                include_values: false,
            },
            settings,
            tuning,
        )
        .map_err(error_text);
    (bytes, result)
}

/// Rounds of two chunks of three instructions.
const SMALL_ROUNDS: StreamTuning = StreamTuning {
    chunk_instructions: 3,
    workers: 2,
};

/// The header is printed before the rows exist, so it is a prediction. The
/// decoder is replaced here by one that answers one chunk wrongly, which the
/// command line cannot do. The listing must stop with an error before it
/// writes that chunk, not print rows that contradict the header.
#[test]
fn streamed_disassembly_stops_at_a_chunk_that_does_not_match_the_header() {
    let image = long_image(Architecture::Arm64);
    let index = AnnotationIndex::build(&image);
    let decode = section_decoder(&image, &index, SECTION, true);
    // The fifth chunk (rows 12 to 14) is in the third round.
    let bad_chunk = TEXT_ADDRESS + 4 * 12;
    let wrong_start = |addresses: Range<u64>| {
        if addresses.start == bad_chunk {
            decode(addresses.start + 4..addresses.end + 4)
        } else {
            decode(addresses)
        }
    };
    let one_row_short = |addresses: Range<u64>| {
        if addresses.start == bad_chunk {
            decode(addresses.start..addresses.end - 4)
        } else {
            decode(addresses)
        }
    };
    let one_row_long = |addresses: Range<u64>| {
        if addresses.start == bad_chunk {
            decode(addresses.start..addresses.end + 4)
        } else {
            decode(addresses)
        }
    };
    let liars: [(&str, &ChunkDecoder<'_>, &str); 3] = [
        (
            "wrong start",
            &wrong_start,
            "internal_error: the disassembly does not match its header: the chunk for \
             0x100004030..0x10000403c holds 3 instructions from 0x100004034, expected 3",
        ),
        (
            "one row short",
            &one_row_short,
            "internal_error: the disassembly does not match its header: the chunk for \
             0x100004030..0x10000403c holds 2 instructions from 0x100004030, expected 3",
        ),
        (
            "one row long",
            &one_row_long,
            "internal_error: the disassembly does not match its header: the chunk for \
             0x100004030..0x10000403c holds 4 instructions from 0x100004030, expected 3",
        ),
    ];
    for settings in FORMATS {
        let (whole, result) = write_with_decoder(&image, settings, SMALL_ROUNDS, &decode);
        assert_eq!(result, Ok(()));
        // The header and the rows of the first two rounds: 12 rows.
        let (partial, result) =
            write_with_decoder(&image, settings, SMALL_ROUNDS, &|addresses: Range<u64>| {
                if addresses.start >= bad_chunk {
                    Err(CliRunError::command("decode_error", "no more rows"))
                } else {
                    decode(addresses)
                }
            });
        // A failure of the decoder itself ends the listing the same way.
        assert_eq!(result, Err("decode_error: no more rows".to_string()));
        assert!(partial.len() < whole.len() && whole.starts_with(&partial));
        if settings.format == output::OutputFormat::Text {
            assert_eq!(partial.iter().filter(|byte| **byte == b'\n').count(), 13);
        } else {
            let text = String::from_utf8(partial.clone()).expect("utf8");
            assert_eq!(text.matches("\"mnemonic\"").count(), 12);
        }

        for (name, liar, message) in liars {
            let (bytes, result) = write_with_decoder(&image, settings, SMALL_ROUNDS, liar);
            assert_eq!(result, Err(message.to_string()), "{name} {settings:?}");
            assert!(bytes == partial, "{name} {settings:?}: what was written");
        }
    }
}

/// The first round is decoded before the header is written, so a mismatch
/// there leaves stdout empty, as an error of the whole-window path does.
#[test]
fn streamed_disassembly_writes_nothing_when_the_first_round_does_not_match() {
    let image = long_image(Architecture::Arm64);
    let index = AnnotationIndex::build(&image);
    let decode = section_decoder(&image, &index, SECTION, true);
    for bad_row in [0, 3] {
        let bad_chunk = TEXT_ADDRESS + 4 * bad_row;
        let liar = |addresses: Range<u64>| {
            if addresses.start == bad_chunk {
                decode(addresses.start + 4..addresses.end + 4)
            } else {
                decode(addresses)
            }
        };
        for settings in FORMATS {
            let (bytes, result) = write_with_decoder(&image, settings, SMALL_ROUNDS, &liar);
            let error = result.expect_err("the chunk does not match");
            assert!(error.starts_with("internal_error: "), "{error}");
            assert!(bytes.is_empty(), "row {bad_row} {settings:?}");
        }
    }
}

/// Accepts `room` bytes, then fails every write.
struct FullAfter {
    room: usize,
    written: Vec<u8>,
}

impl io::Write for FullAfter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.room == 0 {
            return Err(io::Error::other("the writer is full"));
        }
        let taken = bytes.len().min(self.room);
        self.room -= taken;
        self.written.extend_from_slice(&bytes[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A writer that fails ends the listing with that error, wherever it fails:
/// in the header, in a row or in the footer.
#[test]
fn streamed_disassembly_returns_the_error_of_a_failed_write() {
    let image = long_image(Architecture::Arm64);
    for settings in FORMATS {
        let whole = listing(
            &image,
            section_target(SECTION),
            plain(),
            settings,
            SMALL_ROUNDS,
        )
        .expect("listing")
        .bytes;
        for room in [0, 10, 500, whole.len() - 1] {
            let mut out = FullAfter {
                room,
                written: Vec::new(),
            };
            let result = write_disasm(
                &mut out,
                &image,
                request(section_target(SECTION), plain()),
                settings,
                SMALL_ROUNDS,
            );
            assert!(
                matches!(&result, Err(DisasmWriteError::Write(error)) if error.to_string() == "the writer is full"),
                "{settings:?} with room for {room} bytes"
            );
            assert!(out.written == whole[..room], "{settings:?} {room}");
        }
    }
}
