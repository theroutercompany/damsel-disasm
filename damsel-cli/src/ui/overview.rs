//! `GET /api/images/{id}/overview` (WEB-F37): the facts about an image for
//! the "Image overview" panel of the page.
//!
//! The facts come from the loaders' models where they hold them (the ELF
//! entry point, build id, dynamic entries and symbols; the Mach-O entry
//! point, segments, rpaths, function starts and exports). What the models
//! leave out is read from the image bytes here, with every read inside the
//! slice: the Mach-O file type, `LC_UUID`, the dylib commands with their
//! weak and re-export kinds, `LC_CODE_SIGNATURE` and `LC_BUILD_VERSION`, and
//! the text of an ELF `PT_INTERP`. A fact the image does not give is `null`,
//! and the page says "unknown": nothing is filled in by guessing.
//!
//! The server answers one request at a time, so the work is bounded: the
//! load commands are walked up to `MAX_COMMANDS` of them, each list is cut at
//! `MAX_LIST` entries (and says so) and each text at `MAX_TEXT` (1024) bytes. The
//! answer is built once per stored image and kept with it
//! (`StoredImageHandle::overview`).

use super::image::{ServedImage, elf_regions};
use super::imports::import_count;
use super::{ApiError, AppState, lookup_image};
use axum::Json;
use axum::extract::{Path, State};
use damsel_core::BinaryImage;
use damsel_elf::{ElfDynamicEntry, ElfImage};
use serde_json::{Value, json};
use std::collections::HashSet;

/// The most entries of a list (libraries, rpaths) the answer holds.
const MAX_LIST: usize = 1000;
/// The most bytes of a name, a path or the interpreter the answer holds.
const MAX_TEXT: usize = 1024;
/// The most load commands read from a Mach-O file. Real images have a few
/// dozen; the limit keeps a hostile header from costing a walk of the file.
const MAX_COMMANDS: u32 = 1 << 16;
/// The size of a `dylib_command` before its name: the least name offset.
const DYLIB_NAME_MIN: usize = 24;

/// `0x..` text for an address: a 64-bit value is not exact as a JSON number.
fn hex(value: u64) -> String {
    format!("{value:#x}")
}

/// The text of `bytes` up to the first NUL, at most `MAX_TEXT` bytes of it.
fn text_of(bytes: &[u8]) -> String {
    let bytes = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
    let bytes = &bytes[..bytes.len().min(MAX_TEXT)];
    String::from_utf8_lossy(bytes).into_owned()
}

/// The text, cut at `MAX_TEXT` bytes on a character boundary.
fn cut(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_string();
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

// --- Mach-O load commands.

const MH_MAGIC_64: u32 = 0xfeed_facf;
const MH_PIE: u32 = 0x20_0000;
const LC_REQ_DYLD: u32 = 0x8000_0000;
const LC_LOAD_DYLIB: u32 = 0xc;
const LC_ID_DYLIB: u32 = 0xd;
const LC_UUID: u32 = 0x1b;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const LC_VERSION_MIN_MACOSX: u32 = 0x24;
const LC_VERSION_MIN_IPHONEOS: u32 = 0x25;
const LC_VERSION_MIN_TVOS: u32 = 0x2f;
const LC_VERSION_MIN_WATCHOS: u32 = 0x30;
const LC_BUILD_VERSION: u32 = 0x32;
const LC_LOAD_WEAK_DYLIB: u32 = 0x18 | LC_REQ_DYLD;
const LC_REEXPORT_DYLIB: u32 = 0x1f | LC_REQ_DYLD;
const LC_LOAD_UPWARD_DYLIB: u32 = 0x23 | LC_REQ_DYLD;

/// One dylib a Mach-O image links.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Library {
    name: String,
    /// `load`, `weak`, `reexport` or `upward`.
    kind: &'static str,
}

/// What the load commands of a little-endian 64-bit Mach-O slice say that
/// the loader's model does not hold.
#[derive(Debug, Default, PartialEq, Eq)]
struct MachoCommands {
    file_type: Option<u32>,
    flags: u32,
    uuid: Option<String>,
    install_name: Option<String>,
    libraries: Vec<Library>,
    libraries_cut: bool,
    /// `Some(true)` when the image has the command; `Some(false)` when every
    /// load command was read and none is it; `None` when they could not all
    /// be read.
    code_signature: Option<bool>,
    /// `(platform, minimum OS, SDK)` as `LC_BUILD_VERSION` or an older
    /// `LC_VERSION_MIN_*` gives them. An image with several (a zippered one
    /// has two `LC_BUILD_VERSION`) gives the first one only.
    build: Option<(&'static str, String, Option<String>)>,
}

/// A packed version, `xxxx.yy.zz`, as text: the patch only when it is not 0.
fn packed_version(value: u32) -> String {
    let (major, minor, patch) = (value >> 16, (value >> 8) & 0xff, value & 0xff);
    if patch == 0 {
        format!("{major}.{minor}")
    } else {
        format!("{major}.{minor}.{patch}")
    }
}

fn platform_name(platform: u32) -> &'static str {
    match platform {
        1 => "macOS",
        2 => "iOS",
        3 => "tvOS",
        4 => "watchOS",
        5 => "bridgeOS",
        6 => "Mac Catalyst",
        7 => "iOS Simulator",
        8 => "tvOS Simulator",
        9 => "watchOS Simulator",
        10 => "DriverKit",
        11 => "visionOS",
        12 => "visionOS Simulator",
        _ => "unknown platform",
    }
}

/// An `LC_UUID` as the usual 8-4-4-4-12 text.
fn uuid_text(bytes: &[u8]) -> String {
    let digits: String = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &digits[0..8],
        &digits[8..12],
        &digits[12..16],
        &digits[16..20],
        &digits[20..32]
    )
}

/// Reads the load commands of `slice`. Every read stays inside the slice and
/// inside the load commands; a command that does not fit ends the walk, and
/// what was read before it is kept. Empty for what is not a little-endian
/// 64-bit Mach-O.
fn macho_commands(slice: &[u8]) -> MachoCommands {
    const HEADER: usize = 32;
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(slice.get(at..at + 4)?.try_into().ok()?))
    };
    let mut found = MachoCommands::default();
    if word(0) != Some(MH_MAGIC_64) {
        return found;
    }
    found.file_type = word(12);
    found.flags = word(24).unwrap_or(0);
    let (Some(count), Some(total)) = (word(16), word(20)) else {
        return found;
    };
    let end = HEADER.saturating_add(total as usize).min(slice.len());
    let mut at = HEADER;
    let mut complete = count <= MAX_COMMANDS && end == HEADER.saturating_add(total as usize);
    let mut signed = false;
    for _ in 0..count.min(MAX_COMMANDS) {
        let (Some(command), Some(size)) = (word(at), word(at + 4)) else {
            complete = false;
            break;
        };
        let size = size as usize;
        if size < 8 || at.saturating_add(size) > end {
            complete = false;
            break;
        }
        let body = &slice[at..at + size];
        match command {
            LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB | LC_REEXPORT_DYLIB | LC_LOAD_UPWARD_DYLIB
            | LC_ID_DYLIB => {
                // dylib_command: the name starts at the offset in its field.
                let name = word(at + 8)
                    .map(|offset| offset as usize)
                    // The name follows the 24 bytes of the dylib_command.
                    .filter(|offset| (DYLIB_NAME_MIN..size).contains(offset))
                    .map(|offset| text_of(&body[offset..]));
                match (command, name) {
                    (LC_ID_DYLIB, name) => {
                        found.install_name = found.install_name.take().or(name);
                    }
                    (_, Some(name)) if found.libraries.len() < MAX_LIST => {
                        found.libraries.push(Library {
                            name,
                            kind: match command {
                                LC_LOAD_WEAK_DYLIB => "weak",
                                LC_REEXPORT_DYLIB => "reexport",
                                LC_LOAD_UPWARD_DYLIB => "upward",
                                _ => "load",
                            },
                        });
                    }
                    (_, Some(_)) => found.libraries_cut = true,
                    // A name the command does not hold: a library the list
                    // cannot show.
                    (_, None) => found.libraries_cut = true,
                }
            }
            LC_UUID if size >= 24 && found.uuid.is_none() => {
                found.uuid = Some(uuid_text(&body[8..24]));
            }
            LC_CODE_SIGNATURE => signed = true,
            LC_BUILD_VERSION if size >= 24 && found.build.is_none() => {
                let (Some(platform), Some(minos), Some(sdk)) =
                    (word(at + 8), word(at + 12), word(at + 16))
                else {
                    complete = false;
                    break;
                };
                found.build = Some((
                    platform_name(platform),
                    packed_version(minos),
                    (sdk != 0).then(|| packed_version(sdk)),
                ));
            }
            LC_VERSION_MIN_MACOSX
            | LC_VERSION_MIN_IPHONEOS
            | LC_VERSION_MIN_TVOS
            | LC_VERSION_MIN_WATCHOS
                if size >= 16 && found.build.is_none() =>
            {
                let (Some(version), Some(sdk)) = (word(at + 8), word(at + 12)) else {
                    complete = false;
                    break;
                };
                let platform = match command {
                    LC_VERSION_MIN_MACOSX => "macOS",
                    LC_VERSION_MIN_IPHONEOS => "iOS",
                    LC_VERSION_MIN_TVOS => "tvOS",
                    _ => "watchOS",
                };
                found.build = Some((
                    platform,
                    packed_version(version),
                    (sdk != 0).then(|| packed_version(sdk)),
                ));
            }
            _ => {}
        }
        at += size;
    }
    found.code_signature = if signed {
        Some(true)
    } else {
        complete.then_some(false)
    };
    found
}

/// The file type of a Mach-O as the page says it.
fn macho_file_type(commands: &MachoCommands) -> Option<&'static str> {
    Some(match commands.file_type? {
        1 => "object file",
        2 if commands.flags & MH_PIE != 0 => "PIE executable",
        2 => "executable",
        3 => "fixed VM library",
        4 => "core file",
        5 => "preloaded executable",
        6 => "dylib",
        7 => "dynamic linker",
        8 => "bundle",
        9 => "dylib stub",
        10 => "debug symbols (dSYM)",
        11 => "kernel extension",
        12 => "file set",
        _ => return None,
    })
}

fn macho_overview(image: &BinaryImage, served: &ServedImage) -> Value {
    let commands = macho_commands(image.slice_bytes());
    let file_type = macho_file_type(&commands);
    // The image is mapped from its `__TEXT` segment; an object file is not
    // mapped at all.
    let base = (commands.file_type != Some(1))
        .then(|| {
            image
                .segments()
                .iter()
                .find(|segment| segment.name == "__TEXT")
                .or_else(|| {
                    image
                        .segments()
                        .iter()
                        .find(|segment| segment.file_offset == 0 && segment.file_size > 0)
                })
                .map(|segment| segment.address)
        })
        .flatten();
    let symbols = image.symbols();
    // A stripped image keeps its global symbols (its exports) and its
    // undefined ones; what a strip removes are the local definitions.
    let stripped = !symbols
        .iter()
        .any(|symbol| symbol.defined && !symbol.global && !symbol.name.is_empty());
    let functions = image.dyld().function_starts.len();
    json!({
        "format": "Mach-O",
        "architecture": image.architecture().to_string(),
        "fileType": file_type,
        "entryPoint": image.entry_point().map(hex),
        "imageBase": base.map(hex),
        "buildId": commands.uuid.as_ref().map(|uuid| json!({ "kind": "LC_UUID", "value": uuid })),
        "installName": commands.install_name,
        "libraries": commands
            .libraries
            .iter()
            .map(|library| json!({
                "name": library.name,
                "kind": library.kind,
                "weak": library.kind == "weak",
            }))
            .collect::<Vec<_>>(),
        "librariesTruncated": commands.libraries_cut,
        "rpaths": image
            .dyld()
            .rpaths
            .iter()
            .take(MAX_LIST)
            .map(|path| json!({ "path": cut(path), "kind": "rpath" }))
            .collect::<Vec<_>>(),
        "rpathsTruncated": image.dyld().rpaths.len() > MAX_LIST,
        "interpreter": null,
        "stripped": stripped,
        "symbols": symbols.len(),
        "counts": {
            "sections": image.sections().len(),
            "segments": image.segments().len(),
            "functions": (functions > 0).then_some(functions),
            "imports": import_count(served),
            "exports": image.dyld().exported_symbols.len(),
        },
        "codeSignature": commands.code_signature,
        "minimumOs": commands
            .build
            .as_ref()
            .map(|(platform, version, _)| json!({ "platform": platform, "version": version })),
        "sdk": commands.build.as_ref().and_then(|(_, _, sdk)| sdk.clone()),
    })
}

// --- ELF.

/// The text of the `PT_INTERP` segment: `None` when the image has none,
/// `Some("")` when it has one whose text the file does not hold.
fn elf_interpreter(image: &ElfImage) -> Option<String> {
    let segment = image
        .segments
        .iter()
        .find(|segment| segment.kind == "interp")?;
    let text = usize::try_from(segment.file_offset)
        .ok()
        .zip(usize::try_from(segment.file_size.min(MAX_TEXT as u64)).ok())
        .and_then(|(start, length)| image.slice_bytes().get(start..start.checked_add(length)?))
        .map(text_of)
        .unwrap_or_default();
    Some(text)
}

/// The file type of an ELF as the page says it.
fn elf_file_type(
    relocatable: bool,
    position_independent: bool,
    interpreter: bool,
    soname: bool,
    pie_flag: bool,
) -> &'static str {
    if relocatable {
        "object file"
    } else if position_independent {
        // `DF_1_PIE` of `DT_FLAGS_1` says it is an executable, a static PIE
        // included, whatever it names (glibc will not `dlopen` it). Without it (a linker that does not write it) the two
        // are told apart by what they name: a shared library has a SONAME
        // (libc names an interpreter too); a PIE executable has an
        // interpreter and no SONAME. With neither the file does not say.
        match (pie_flag, interpreter, soname) {
            (true, _, _) => "PIE executable",
            (false, _, true) => "shared object",
            (false, true, false) => "PIE executable",
            (false, false, false) => "shared object or PIE",
        }
    } else {
        "executable"
    }
}

fn elf_overview(image: &ElfImage, served: &ServedImage) -> Value {
    let interpreter = elf_interpreter(image);
    let file_type = elf_file_type(
        image.is_relocatable,
        image.is_position_independent,
        interpreter.is_some(),
        image.soname.is_some(),
        image.dynamic.iter().any(|entry| {
            matches!(entry, ElfDynamicEntry::Flags(text)
                if text.split_whitespace().any(|flag| flag == "PIE"))
        }),
    );
    let loads = || {
        image
            .segments
            .iter()
            .filter(|segment| segment.kind == "load")
    };
    let base = (!image.is_relocatable)
        .then(|| loads().map(|segment| segment.address).min())
        .flatten();
    let needed: Vec<&String> = image
        .dynamic
        .iter()
        .filter_map(|entry| match entry {
            ElfDynamicEntry::Needed(name) => Some(name),
            _ => None,
        })
        .collect();
    let paths: Vec<(&String, &'static str)> = image
        .dynamic
        .iter()
        .filter_map(|entry| match entry {
            ElfDynamicEntry::Rpath(path) => Some((path, "rpath")),
            ElfDynamicEntry::Runpath(path) => Some((path, "runpath")),
            _ => None,
        })
        .collect();
    // Without section headers the file does not say whether it had a table.
    let has_headers = !image.sections.is_empty();
    let has_symtab = image
        .sections
        .iter()
        .any(|section| section.name == ".symtab");
    let functions: HashSet<u64> = image
        .symbols
        .iter()
        .filter(|symbol| symbol.defined && symbol.is_text && !symbol.name.is_empty())
        .map(|symbol| symbol.address)
        .collect();
    let exports: HashSet<&str> = image
        .symbols
        .iter()
        .filter(|symbol| symbol.dynamic && symbol.defined && !symbol.name.is_empty())
        .map(|symbol| symbol.name.as_str())
        .collect();
    json!({
        "format": "ELF",
        "architecture": image.architecture.to_string(),
        "fileType": file_type,
        "entryPoint": (!image.is_relocatable && image.entry_address != 0)
            .then(|| hex(image.entry_address)),
        "imageBase": base.map(hex),
        "buildId": image
            .build_id
            .as_ref()
            .map(|id| json!({ "kind": "GNU build ID", "value": id })),
        "installName": image.soname.as_ref().map(|name| cut(name)),
        "libraries": needed
            .iter()
            .take(MAX_LIST)
            .map(|name| json!({ "name": cut(name), "kind": "needed", "weak": null }))
            .collect::<Vec<_>>(),
        "librariesTruncated": needed.len() > MAX_LIST,
        "rpaths": paths
            .iter()
            .take(MAX_LIST)
            .map(|(path, kind)| json!({ "path": cut(path), "kind": kind }))
            .collect::<Vec<_>>(),
        "rpathsTruncated": paths.len() > MAX_LIST,
        "interpreter": interpreter,
        "stripped": has_headers.then_some(!has_symtab),
        "symbols": has_headers.then(|| image.symbols.iter().filter(|symbol| !symbol.dynamic).count()),
        "counts": {
            "sections": elf_regions(image).len(),
            "segments": image.segments.len(),
            "functions": (!functions.is_empty()).then_some(functions.len()),
            "imports": import_count(served),
            "exports": exports.len(),
        },
        "codeSignature": null,
        "minimumOs": null,
        "sdk": null,
    })
}

/// The answer of the route for `image`.
fn overview_answer(image: &ServedImage) -> Value {
    match image {
        ServedImage::MachO(macho) => macho_overview(macho, image),
        ServedImage::Elf(elf) => elf_overview(elf, image),
    }
}

/// GET /api/images/{id}/overview — the facts about the image.
///
/// ```json
/// { "format": "ELF", "architecture": "x86_64", "fileType": "PIE executable",
///   "entryPoint": "0x1080", "imageBase": "0x0",
///   "buildId": { "kind": "GNU build ID", "value": "f2f8…" },
///   "installName": null,
///   "libraries": [{ "name": "libc.so.6", "kind": "needed", "weak": null }],
///   "librariesTruncated": false,
///   "rpaths": [{ "path": "/opt/lib", "kind": "runpath" }],
///   "rpathsTruncated": false,
///   "interpreter": "/lib64/ld-linux-x86-64.so.2",
///   "stripped": false, "symbols": 38,
///   "counts": { "sections": 31, "segments": 13, "functions": 12,
///               "imports": 4, "exports": 2 },
///   "codeSignature": null, "minimumOs": null, "sdk": null }
/// ```
///
/// `format` is `ELF` or `Mach-O` (the page does not open a dyld shared
/// cache). Addresses are `"0x.."` text. A fact the image does not give is
/// `null`; the page says "unknown". `fileType` is `executable`,
/// `PIE executable` (an ELF `ET_DYN` with `DF_1_PIE` in `DT_FLAGS_1`, or, where
/// the file has no such flag, with an interpreter and no `DT_SONAME`),
/// `shared object` (an `ET_DYN` with a `DT_SONAME`), `shared object or PIE`
/// (an `ET_DYN` with none of those: the file does not say), `object file`, `dylib`, `bundle` and the other Mach-O file types.
/// `entryPoint` is null for an object file and for an image with none;
/// `imageBase` is the lowest `PT_LOAD` address (ELF) or the `__TEXT`
/// address (Mach-O), null for an object file. `buildId.kind` is
/// `GNU build ID` (`NT_GNU_BUILD_ID`) or `LC_UUID`. `libraries[].kind` is
/// `needed` (`DT_NEEDED`), or `load`, `weak`, `reexport` or `upward` for the
/// Mach-O dylib commands; `weak` is true for `LC_LOAD_WEAK_DYLIB`, false for
/// the other Mach-O kinds and null for an ELF, which has no weak libraries.
/// `rpaths[].kind` is `rpath` (`DT_RPATH`, `LC_RPATH`) or `runpath`.
/// `interpreter` is the `PT_INTERP` text, null when the image has none and
/// `""` when it has one whose text the file does not hold. `stripped` is
/// true for an ELF with section headers and no `.symtab`, and for a Mach-O
/// with no local symbol definitions; `symbols` is the number of symbols the loader
/// kept: for an ELF those it took from `.symtab` (not the dynamic ones; not
/// the raw count of the table), for a Mach-O all of the image's.
/// `counts.sections` is the number of rows of the sections route. `counts.functions` is the
/// number of `LC_FUNCTION_STARTS` entries (Mach-O) or of defined symbols in
/// executable sections (ELF), null when there are none: the image does not
/// say how many functions it has. `codeSignature`, `minimumOs` (`{ platform,
/// version }`) and `sdk` are Mach-O facts; null for an ELF.
///
/// Lists are cut at 1000 entries (`librariesTruncated`, `rpathsTruncated`)
/// and each text at 1024 bytes. A Mach-O dylib command that holds no name
/// (its name offset lies inside the command header) is left out of the list
/// and sets `librariesTruncated`. The answer is built by the first request and
/// kept with the image.
pub(super) async fn image_overview(
    State(state): State<AppState>,
    Path(image_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let stored = lookup_image(&state, &image_id)?;
    let answer = stored
        .overview
        .get_or_init(|| overview_answer(&stored.image));
    Ok(Json(answer.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 64-bit Mach-O of the given file type and flags whose load commands
    /// are `commands`, each already padded to 8 bytes.
    fn macho(file_type: u32, flags: u32, commands: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = commands.concat();
        let mut slice = vec![0u8; 32];
        slice[..4].copy_from_slice(&MH_MAGIC_64.to_le_bytes());
        slice[12..16].copy_from_slice(&file_type.to_le_bytes());
        slice[16..20].copy_from_slice(&(commands.len() as u32).to_le_bytes());
        slice[20..24].copy_from_slice(&(body.len() as u32).to_le_bytes());
        slice[24..28].copy_from_slice(&flags.to_le_bytes());
        slice.extend_from_slice(&body);
        slice
    }

    fn command(kind: u32, payload: &[u8]) -> Vec<u8> {
        let size = (8 + payload.len()).next_multiple_of(8);
        let mut out = vec![0u8; size];
        out[..4].copy_from_slice(&kind.to_le_bytes());
        out[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        out[8..8 + payload.len()].copy_from_slice(payload);
        out
    }

    fn dylib(kind: u32, name: &str) -> Vec<u8> {
        // name offset 24, then timestamp and two versions.
        let mut payload = vec![0u8; 16];
        payload[..4].copy_from_slice(&24u32.to_le_bytes());
        payload.extend_from_slice(name.as_bytes());
        payload.push(0);
        command(kind, &payload)
    }

    #[test]
    fn packed_versions_drop_a_zero_patch() {
        assert_eq!(packed_version(13 << 16), "13.0");
        assert_eq!(packed_version((14 << 16) | (2 << 8)), "14.2");
        assert_eq!(packed_version((14 << 16) | (2 << 8) | 1), "14.2.1");
    }

    #[test]
    fn uuid_is_written_in_groups() {
        let bytes: Vec<u8> = (0..16).collect();
        assert_eq!(uuid_text(&bytes), "00010203-0405-0607-0809-0A0B0C0D0E0F");
    }

    #[test]
    fn dylib_kinds_are_told_apart() {
        let slice = macho(
            6,
            0,
            &[
                dylib(LC_LOAD_DYLIB, "/a"),
                dylib(LC_LOAD_WEAK_DYLIB, "/b"),
                dylib(LC_REEXPORT_DYLIB, "/c"),
                dylib(LC_ID_DYLIB, "@rpath/me.dylib"),
            ],
        );
        let found = macho_commands(&slice);
        let kinds: Vec<_> = found
            .libraries
            .iter()
            .map(|library| (library.name.as_str(), library.kind))
            .collect();
        assert_eq!(kinds, [("/a", "load"), ("/b", "weak"), ("/c", "reexport")]);
        assert_eq!(found.install_name.as_deref(), Some("@rpath/me.dylib"));
        assert_eq!(macho_file_type(&found), Some("dylib"));
        assert_eq!(found.code_signature, Some(false));
    }

    #[test]
    fn build_version_and_signature_are_read() {
        let mut build = vec![0u8; 16];
        build[..4].copy_from_slice(&1u32.to_le_bytes());
        build[4..8].copy_from_slice(&(13u32 << 16).to_le_bytes());
        build[8..12].copy_from_slice(&((26u32 << 16) | (4 << 8)).to_le_bytes());
        let slice = macho(
            2,
            MH_PIE,
            &[
                command(LC_BUILD_VERSION, &build),
                command(LC_CODE_SIGNATURE, &[0; 8]),
            ],
        );
        let found = macho_commands(&slice);
        assert_eq!(
            found.build,
            Some(("macOS", "13.0".to_string(), Some("26.4".to_string())))
        );
        assert_eq!(found.code_signature, Some(true));
        assert_eq!(macho_file_type(&found), Some("PIE executable"));
    }

    #[test]
    fn an_old_version_command_gives_the_versions_when_there_is_no_build_version() {
        let mut min = vec![0u8; 8];
        min[..4].copy_from_slice(&((10u32 << 16) | (15 << 8)).to_le_bytes());
        min[4..8].copy_from_slice(&0u32.to_le_bytes());
        let found = macho_commands(&macho(2, 0, &[command(LC_VERSION_MIN_MACOSX, &min)]));
        assert_eq!(found.build, Some(("macOS", "10.15".to_string(), None)));
    }

    #[test]
    fn a_command_that_does_not_fit_ends_the_walk_and_leaves_the_signature_unknown() {
        let mut slice = macho(
            2,
            0,
            &[dylib(LC_LOAD_DYLIB, "/a"), dylib(LC_LOAD_DYLIB, "/b")],
        );
        // The second command claims more bytes than the commands hold.
        let second = 32 + dylib(LC_LOAD_DYLIB, "/a").len();
        slice[second + 4..second + 8].copy_from_slice(&0x1000u32.to_le_bytes());
        let found = macho_commands(&slice);
        assert_eq!(found.libraries.len(), 1);
        assert_eq!(found.code_signature, None);
        // A size below the command header ends it too.
        slice[second + 4..second + 8].copy_from_slice(&4u32.to_le_bytes());
        assert_eq!(macho_commands(&slice).code_signature, None);
    }

    #[test]
    fn a_name_offset_outside_the_command_is_no_name() {
        let mut bad = dylib(LC_LOAD_DYLIB, "/a");
        bad[8..12].copy_from_slice(&0x1000u32.to_le_bytes());
        let mut low = dylib(LC_LOAD_DYLIB, "/a");
        low[8..12].copy_from_slice(&4u32.to_le_bytes());
        let found = macho_commands(&macho(2, 0, &[bad, low, dylib(LC_LOAD_DYLIB, "/ok")]));
        assert_eq!(found.libraries.len(), 1);
        assert_eq!(found.libraries[0].name, "/ok");
        // The dropped command leaves the list incomplete.
        assert!(found.libraries_cut);
    }

    #[test]
    fn a_header_that_claims_more_commands_than_it_holds_reads_what_is_there() {
        let mut slice = macho(2, 0, &[dylib(LC_LOAD_DYLIB, "/a")]);
        slice[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        slice[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
        let found = macho_commands(&slice);
        assert_eq!(found.libraries.len(), 1);
        assert_eq!(found.code_signature, None);
        // Not a Mach-O, or a header cut short: nothing is known.
        assert_eq!(macho_commands(&slice[..20]).file_type, Some(2));
        assert_eq!(macho_commands(&[]), MachoCommands::default());
        assert_eq!(macho_commands(&[0u8; 64]), MachoCommands::default());
    }

    #[test]
    fn the_list_of_libraries_is_cut() {
        let many: Vec<Vec<u8>> = (0..MAX_LIST + 5)
            .map(|index| dylib(LC_LOAD_DYLIB, &format!("/lib{index}")))
            .collect();
        let found = macho_commands(&macho(2, 0, &many));
        assert_eq!(found.libraries.len(), MAX_LIST);
        assert!(found.libraries_cut);
    }

    #[test]
    fn a_long_name_is_cut_on_a_character_boundary() {
        let name = "é".repeat(MAX_TEXT);
        let found = macho_commands(&macho(2, 0, &[dylib(LC_LOAD_DYLIB, &name)]));
        assert!(found.libraries[0].name.len() <= MAX_TEXT);
        let cut = cut(&name);
        assert!(cut.len() <= MAX_TEXT && name.starts_with(&cut));
    }

    #[test]
    fn a_dylib_name_offset_inside_the_command_header_is_no_name() {
        // The name starts after the 24 bytes of the dylib_command.
        let mut inside = dylib(LC_LOAD_DYLIB, "/a");
        inside[8..12].copy_from_slice(&16u32.to_le_bytes());
        let found = macho_commands(&macho(2, 0, &[inside, dylib(LC_LOAD_DYLIB, "/ok")]));
        assert_eq!(found.libraries.len(), 1);
        assert_eq!(found.libraries[0].name, "/ok");
    }

    #[test]
    fn a_name_is_cut_at_a_kilobyte() {
        let name = "x".repeat(4096);
        let found = macho_commands(&macho(2, 0, &[dylib(LC_LOAD_DYLIB, &name)]));
        assert_eq!(found.libraries[0].name.len(), 1024);
        assert_eq!(cut(&name).len(), 1024);
    }

    #[test]
    fn an_elf_with_an_interpreter_and_a_soname_is_a_shared_object_unless_df_1_pie_says_otherwise() {
        // Position independent, `ld.so` named: a PIE executable has no
        // SONAME; a shared library that names an interpreter (libc) does.
        assert_eq!(
            elf_file_type(false, true, true, false, false),
            "PIE executable"
        );
        assert_eq!(
            elf_file_type(false, true, true, true, false),
            "shared object"
        );
        assert_eq!(
            elf_file_type(false, true, false, true, false),
            "shared object"
        );
        // Neither fact: a static PIE or a library with no SONAME.
        assert_eq!(
            elf_file_type(false, true, false, false, false),
            "shared object or PIE"
        );
        // `DF_1_PIE` says it: a static PIE has no interpreter either.
        assert_eq!(
            elf_file_type(false, true, false, false, true),
            "PIE executable"
        );
        // The flag wins over a SONAME: glibc refuses to `dlopen` such a file
        // as a position-independent executable.
        assert_eq!(
            elf_file_type(false, true, true, true, true),
            "PIE executable"
        );
        assert_eq!(
            elf_file_type(false, true, false, true, true),
            "PIE executable"
        );
        assert_eq!(
            elf_file_type(true, true, false, false, false),
            "object file"
        );
        assert_eq!(
            elf_file_type(false, false, true, false, false),
            "executable"
        );
    }
}
