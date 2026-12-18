//! The image behind the image routes: a Mach-O or an ELF64.
//!
//! The Mach-O side of every route stays in the parent module and reads the
//! `BinaryImage` it always read. This module holds what the routes ask of
//! either format (`ServedImage`) and the ELF side of each image route. An
//! ELF route answers the JSON shapes of its Mach-O route.

use super::{ApiError, DisasmOptions, DisasmWindow, TargetKind};
use crate::{CliRunError, map_macho_error, output, parse_address};
use damsel_core::{Annotation, Architecture, BinaryImage, DecodedInstruction, Reference};
use damsel_elf::{ElfImage, ElfSymbol};
use damsel_macho::AnnotationTables;
use serde_json::json;
use std::borrow::Cow;
use std::ops::Deref;
use std::path::Path;
use std::sync::OnceLock;

/// The most code the server lifts and renders as one function: bytes,
/// instructions and basic blocks.
///
/// The server answers one request at a time, and the cost of rendering
/// grows much faster than the function (#277): with the cube of the block
/// count where every block branches back to one header. Without limits a
/// megabyte of branches keeps the server busy for many minutes. At these
/// limits the slowest function found renders in about a second in a
/// release build (0.7 s for 2048 such blocks, 1.0 s with 14000 more
/// instructions). The largest functions of `bash` and of glibc are well
/// inside them: 38 KiB, about 10000 instructions and 1628 blocks.
pub(super) const MAX_FUNCTION_BYTES: u64 = 64 << 10;
pub(super) const MAX_FUNCTION_INSTRUCTIONS: usize = 16 << 10;
pub(super) const MAX_FUNCTION_BLOCKS: usize = 2048;

/// The refusal of a function over the limits; `found` says what it has.
fn function_too_large(start: u64, found: String) -> CliRunError {
    CliRunError::command(
        "function_too_large",
        format!(
            "the function at {start:#x} has {found}; the server decompiles a function of up \
             to {MAX_FUNCTION_BYTES:#x} bytes, {MAX_FUNCTION_INSTRUCTIONS} instructions and \
             {MAX_FUNCTION_BLOCKS} blocks"
        ),
    )
}

/// Lift the instructions of one function, for the decompile and cfg
/// routes of either format. More instructions or more blocks than the
/// limits is a `function_too_large`: the count of instructions is checked
/// before the lift, the count of blocks before anything renders them.
pub(super) fn lift_within_limits(
    architecture: Architecture,
    instructions: &[DecodedInstruction],
) -> Result<damsel_decomp::IrFunction, CliRunError> {
    let start = instructions.first().map_or(0, |first| first.address);
    if instructions.len() > MAX_FUNCTION_INSTRUCTIONS {
        // A caller may have stopped decoding one past the limit.
        return Err(function_too_large(
            start,
            format!("more than {MAX_FUNCTION_INSTRUCTIONS} instructions"),
        ));
    }
    let lifted = match architecture {
        Architecture::X86_64 => damsel_decomp::lift_x86_64(instructions),
        Architecture::Arm64 | Architecture::Arm64e => damsel_decomp::lift_arm64(instructions),
    };
    if lifted.blocks.len() > MAX_FUNCTION_BLOCKS {
        return Err(function_too_large(
            start,
            format!("{} blocks", lifted.blocks.len()),
        ));
    }
    Ok(lifted)
}

#[cfg(test)]
thread_local! {
    /// How many times this thread started to load the binary of a project.
    /// Every load of a project starts in `ServedImage::elf_of_project`,
    /// which counts it. Only the tests read it.
    pub(super) static PROJECT_LOADS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// An image the server holds.
pub(super) enum ServedImage {
    MachO(Box<MachoImage>),
    Elf(Box<ElfImage>),
}

/// A Mach-O image and the lookup tables of its disassembler.
///
/// The tables are the engine's annotation index and its tables of symbols
/// (`damsel_macho::AnnotationTables`). Building them costs what the size of
/// the image's symbol, import and stub lists costs, about a tenth of a
/// second for a large program, where decoding, lifting and rendering a
/// small function cost a few milliseconds. So they are built once, by the
/// first request that disassembles, and every later request on the image
/// reads them. They live and die with the image: whoever holds the image
/// keeps them, and the caches that hold images count their size
/// ([`ServedImage::index_bytes`]).
///
/// Threads: the tables are built by `OnceLock`, so two requests that ask at
/// the same time build them once, and are read-only after that.
pub(super) struct MachoImage {
    image: BinaryImage,
    tables: OnceLock<AnnotationTables>,
}

impl MachoImage {
    pub(super) fn new(image: BinaryImage) -> Self {
        Self {
            image,
            tables: OnceLock::new(),
        }
    }

    /// The tables of the image, built by the first call.
    pub(super) fn tables(&self) -> &AnnotationTables {
        self.tables
            .get_or_init(|| AnnotationTables::build(&self.image))
    }

    /// The bytes the tables hold now: none before the first request that
    /// disassembles.
    fn tables_bytes(&self) -> usize {
        self.tables.get().map_or(0, AnnotationTables::heap_bytes)
    }
}

impl Deref for MachoImage {
    type Target = BinaryImage;

    fn deref(&self) -> &BinaryImage {
        &self.image
    }
}

/// The section that holds an address, for the resolve route.
pub(super) struct ResolveSection {
    /// The full name: `__TEXT:__text`, or `.text` in an ELF image.
    pub(super) name: String,
    /// The segment the section names (Mach-O).
    pub(super) segment: Option<String>,
    pub(super) range: std::ops::Range<u64>,
}

impl ServedImage {
    /// Load a file's bytes: an ELF by its magic, anything else as a Mach-O.
    pub(super) fn from_bytes(label: String, bytes: Vec<u8>) -> Result<Self, CliRunError> {
        if is_elf(&bytes) {
            return load_elf(label, bytes, Linking::Linked).map(|image| Self::Elf(Box::new(image)));
        }
        damsel_macho::load_bytes(Some(label), bytes)
            .map(|image| Self::MachO(Box::new(MachoImage::new(image))))
            .map_err(map_macho_error)
    }

    /// Load the file a project was analysed from.
    pub(super) fn from_project(project_dir: &Path) -> Result<Self, CliRunError> {
        match Self::elf_of_project(project_dir)? {
            Some(image) => Ok(image),
            None => crate::load_project_image(project_dir)
                .map(|image| Self::MachO(Box::new(MachoImage::new(image)))),
        }
    }

    /// The image of a project that was analysed from an ELF file; `None`
    /// for any other project.
    fn elf_of_project(project_dir: &Path) -> Result<Option<Self>, CliRunError> {
        #[cfg(test)]
        PROJECT_LOADS.with(|loads| loads.set(loads.get() + 1));
        let Some(crate::ProjectImageSource::File(target)) =
            crate::project_image_source(project_dir)?
        else {
            return Ok(None);
        };
        if !crate::is_elf_file(&target) {
            return Ok(None);
        }
        let bytes = std::fs::read(&target)
            .map_err(|error| CliRunError::command("load_error", error.to_string()))?;
        let label = target
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        // `damsel analyze` takes an object file, so its project is served
        // like any other, at the addresses the loader lays its sections
        // out at (from 0x1000, one after another).
        load_elf(label, bytes, Linking::ObjectAllowed)
            .map(|image| Some(Self::Elf(Box::new(image))))
    }

    /// The bytes the image holds beside its file: the lookup tables of its
    /// disassembler, once a request has built them. The caches that bound
    /// the bytes of the images they keep count this with the file.
    pub(super) fn index_bytes(&self) -> usize {
        match self {
            Self::MachO(image) => image.tables_bytes(),
            Self::Elf(_) => 0,
        }
    }

    /// The bytes of the file the image was loaded from.
    pub(super) fn file_bytes(&self) -> &[u8] {
        match self {
            Self::MachO(image) => image.file_bytes(),
            Self::Elf(image) => image.slice_bytes(),
        }
    }

    /// The file bytes of the image from `address`, at most `length` of
    /// them: fewer where the file bytes of the section (Mach-O) or of the
    /// `PT_LOAD` segment (ELF) that holds the address end, and none where
    /// nothing maps it.
    pub(super) fn bytes_at(&self, address: u64, length: usize) -> &[u8] {
        match self {
            Self::MachO(image) => {
                let Some(section) = image.containing_section(address) else {
                    return &[];
                };
                let end = section
                    .address
                    .saturating_add(section.size.min(section.file_size));
                let available = usize::try_from(end.saturating_sub(address)).unwrap_or(usize::MAX);
                image
                    .bytes_for_virtual_range(address, length.min(available))
                    .map_or(&[], |(_, bytes)| bytes)
            }
            Self::Elf(image) => elf_bytes(image, address, length),
        }
    }

    /// What a client needs to start working with the image: the answer to
    /// an upload, and the `image` of a bound project.
    pub(super) fn payload(&self, image_id: &str, file_name: &str) -> serde_json::Value {
        match self {
            Self::MachO(image) => super::image_payload(image_id, file_name, image),
            Self::Elf(image) => elf_payload(image_id, file_name, image),
        }
    }

    /// The names of the image's defined symbols by address.
    pub(super) fn row_labels(&self) -> output::RowLabels {
        match self {
            Self::MachO(image) => output::RowLabels::new(
                image
                    .symbols()
                    .iter()
                    .filter(|symbol| symbol.defined && !symbol.name.is_empty())
                    .map(|symbol| (symbol.address, symbol.name.clone())),
            ),
            // The external slots of an object file name the calls to them.
            Self::Elf(image) => output::RowLabels::new(
                elf_symbols(image)
                    .map(|symbol| (symbol.address, symbol.name.clone()))
                    .chain(
                        image
                            .externals
                            .iter()
                            .map(|external| (external.address, external.name.clone())),
                    ),
            ),
        }
    }

    /// The names the symbol box suggests from.
    pub(super) fn symbol_names(&self) -> Box<dyn Iterator<Item = &str> + '_> {
        match self {
            Self::MachO(image) => {
                Box::new(image.symbols().iter().map(|symbol| symbol.name.as_str()))
            }
            Self::Elf(image) => Box::new(elf_symbols(image).map(|symbol| symbol.name.as_str())),
        }
    }

    /// Where the section a listing target names starts.
    pub(super) fn section_address(&self, name: &str) -> Option<u64> {
        match self {
            Self::MachO(image) => image.section_by_name(name).map(|section| section.address),
            Self::Elf(image) => elf_regions(image)
                .iter()
                .find(|region| region.name == name)
                .map(|region| region.address),
        }
    }

    /// `symbol_address`, for a request that disassembles: a Mach-O image
    /// answers from its tables, which that request builds or finds anyway,
    /// where `symbol_address` scans the symbol table.
    pub(super) fn symbol_address_for_disassembly(&self, name: &str) -> Option<u64> {
        match self {
            Self::MachO(image) => image
                .tables()
                .symbol_by_name(image, name)
                .map(|symbol| symbol.address),
            Self::Elf(_) => self.symbol_address(name),
        }
    }

    /// Where the symbol a listing target names is.
    pub(super) fn symbol_address(&self, name: &str) -> Option<u64> {
        match self {
            Self::MachO(image) => image.symbol_by_name(name).map(|symbol| symbol.address),
            Self::Elf(image) => elf_symbol(image, name, None).map(|symbol| symbol.address),
        }
    }

    /// The section that holds an address, for the resolve route.
    pub(super) fn section(&self, address: u64) -> Option<ResolveSection> {
        match self {
            Self::MachO(image) => image
                .containing_section(address)
                .map(|section| ResolveSection {
                    name: section.full_name(),
                    segment: Some(section.segment_name.clone()),
                    range: section.address..section.address.saturating_add(section.size),
                }),
            // ELF sections can share an address: `.tbss` takes no bytes
            // of the image's memory and lies over the section after it
            // (`.init_array`), and a section that is not allocated has
            // no address at all. Only allocated sections count; of two
            // that hold the address, `.tbss` comes last, and a section
            // with a known content kind comes before one without. The
            // ELF image has no flag for TLS or no-bits sections, so the
            // name stands in for it.
            Self::Elf(image) => image
                .sections
                .iter()
                .filter(|section| section.allocated)
                .map(|section| {
                    (
                        section,
                        section.address..section.address.saturating_add(section.size),
                    )
                })
                .filter(|(_, range)| range.contains(&address))
                .min_by_key(|(section, _)| (is_tls_no_bits(&section.name), section.kind == "other"))
                .map(|(section, range)| ResolveSection {
                    name: section.name.clone(),
                    segment: None,
                    range,
                }),
        }
    }

    /// The name of the segment that holds an address. An ELF segment has
    /// no name: its kind is the answer, and only `load` segments map
    /// addresses.
    pub(super) fn segment(&self, address: u64) -> Option<String> {
        let holds = |start: u64, size: u64| (start..start.saturating_add(size)).contains(&address);
        match self {
            Self::MachO(image) => image
                .segments()
                .iter()
                .find(|segment| holds(segment.address, segment.size))
                .map(|segment| segment.name.clone()),
            Self::Elf(image) => image
                .segments
                .iter()
                .find(|segment| segment.kind == "load" && holds(segment.address, segment.size))
                .map(|segment| segment.kind.clone()),
        }
    }

    /// The largest size the image has for a defined symbol at `address`;
    /// 0 when it has none (Mach-O symbols have no size).
    pub(super) fn symbol_size(&self, address: u64) -> u64 {
        let sizes: Box<dyn Iterator<Item = u64> + '_> = match self {
            Self::MachO(image) => Box::new(
                image
                    .symbols()
                    .iter()
                    .filter(move |symbol| symbol.defined && symbol.address == address)
                    .map(|symbol| symbol.size),
            ),
            Self::Elf(image) => Box::new(
                image
                    .symbols
                    .iter()
                    .filter(move |symbol| symbol.defined && symbol.address == address)
                    .map(|symbol| symbol.size),
            ),
        };
        sizes.max().unwrap_or(0)
    }

    /// The addresses of the defined symbols with this name. An ELF symbol
    /// counts only when its address lies in an allocated section: the
    /// value of a TLS symbol is an offset into the TLS block and that of
    /// an absolute symbol is no address.
    pub(super) fn symbol_addresses(&self, name: &str) -> Vec<u64> {
        match self {
            Self::MachO(image) => image
                .symbols()
                .iter()
                .filter(|symbol| symbol.defined && symbol.name == name)
                .map(|symbol| symbol.address)
                .collect(),
            Self::Elf(image) => image
                .symbols
                .iter()
                .filter(|symbol| symbol.defined && symbol.name == name)
                .map(|symbol| symbol.address)
                .filter(|address| {
                    image.sections.iter().any(|section| {
                        section.allocated
                            && (section.address..section.address.saturating_add(section.size))
                                .contains(address)
                    })
                })
                .collect(),
        }
    }
}

impl ServedImage {
    /// The code symbols the image defines, as `(address, size, name)` in
    /// address order: where it knows a function starts. A Mach-O symbol
    /// has no size (0).
    pub(super) fn function_starts(&self) -> Vec<(u64, u64, String)> {
        let mut starts: Vec<(u64, u64, String)> = match self {
            Self::MachO(image) => image
                .symbols()
                .iter()
                .filter(|symbol| symbol.defined && symbol.kind == damsel_core::SymbolKind::Text)
                .map(|symbol| (symbol.address, symbol.size, symbol.name.clone()))
                .collect(),
            Self::Elf(image) => image
                .symbols
                .iter()
                .filter(|symbol| symbol.defined && symbol.is_text)
                .map(|symbol| (symbol.address, symbol.size, symbol.name.clone()))
                .collect(),
        };
        starts.sort();
        starts
    }
}

impl ServedImage {
    /// The sections of the image as the image routes list them, with
    /// their address ranges: the names the `image` of a project and the
    /// resolve route give (`__TEXT:__text`, `.text`). An ELF image lists
    /// the sections that are part of the loaded image and have a size.
    pub(super) fn section_ranges(&self) -> Vec<(String, std::ops::Range<u64>)> {
        match self {
            Self::MachO(image) => image
                .sections()
                .iter()
                .map(|section| {
                    (
                        section.full_name(),
                        section.address..section.address.saturating_add(section.size),
                    )
                })
                .collect(),
            Self::Elf(image) => elf_regions(image)
                .iter()
                .map(|region| (region.name.to_string(), region.address..region.end()))
                .collect(),
        }
    }

    /// The sizes the image has for its defined symbols, by address: the
    /// largest where several symbols share one, and none for a symbol
    /// without a size (Mach-O symbols have none). The same sizes
    /// [`ServedImage::symbol_size`] answers one by one.
    pub(super) fn symbol_sizes(&self) -> std::collections::HashMap<u64, u64> {
        let mut sizes = std::collections::HashMap::new();
        let mut note = |address: u64, size: u64| {
            if size > 0 {
                let slot = sizes.entry(address).or_insert(0);
                *slot = (*slot).max(size);
            }
        };
        match self {
            Self::MachO(image) => image
                .symbols()
                .iter()
                .filter(|symbol| symbol.defined)
                .for_each(|symbol| note(symbol.address, symbol.size)),
            Self::Elf(image) => image
                .symbols
                .iter()
                .filter(|symbol| symbol.defined)
                .for_each(|symbol| note(symbol.address, symbol.size)),
        }
        sizes
    }
}

pub(super) fn is_elf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x7fELF")
}

/// The file name of an upload that came with none.
pub(super) fn default_upload_name(bytes: &[u8]) -> &'static str {
    if is_elf(bytes) {
        "uploaded-elf"
    } else {
        "uploaded-macho"
    }
}

/// Whether `load_elf` takes an object file that is not linked (ET_REL).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Linking {
    /// An upload: an object file is refused.
    Linked,
    /// The file of a project, which `damsel analyze` already took.
    ObjectAllowed,
}

/// Load an ELF. The server reads little-endian ELF64 files for x86_64 and
/// arm64; a file of another class, byte order, machine or kind is refused
/// with the reason before the loader sees it: `unsupported_input` for a
/// 32-bit or big-endian file and, unless `linking` allows it, for an
/// object file that is not linked, `unsupported_architecture` for another
/// machine.
fn load_elf(label: String, bytes: Vec<u8>, linking: Linking) -> Result<ElfImage, CliRunError> {
    check_elf_header(&bytes, linking)?;
    damsel_elf::load_bytes(Some(label), bytes).map_err(|error| {
        let code = match &error {
            damsel_elf::ElfError::UnsupportedLayout(_) => "unsupported_input",
            damsel_elf::ElfError::NotAnElf(_) | damsel_elf::ElfError::Malformed(_) => {
                "malformed_input"
            }
            damsel_elf::ElfError::Io(_) => "load_error",
        };
        CliRunError::command(code, error.to_string())
    })
}

/// The refusals of [`load_elf`] that the ELF header alone decides: its
/// class, byte order, machine and, unless `linking` allows it, an object
/// file. A header cut short passes what it does not hold.
fn check_elf_header(bytes: &[u8], linking: Linking) -> Result<(), CliRunError> {
    const EI_CLASS: usize = 4;
    const EI_DATA: usize = 5;
    const E_TYPE: usize = 0x10;
    const ET_REL: u16 = 1;
    const E_MACHINE: usize = 0x12;
    const EM_X86_64: u16 = 62;
    const EM_AARCH64: u16 = 183;
    let unsupported = |message: String| CliRunError::command("unsupported_input", message);
    match bytes.get(EI_CLASS) {
        Some(2) | None => {}
        Some(1) => {
            return Err(unsupported(
                "32-bit ELF is not supported; damsel reads ELF64".into(),
            ));
        }
        Some(class) => {
            return Err(unsupported(format!(
                "ELF class {class} is not supported; damsel reads ELF64"
            )));
        }
    }
    match bytes.get(EI_DATA) {
        Some(1) | None => {}
        Some(2) => {
            return Err(unsupported(
                "big-endian ELF is not supported; damsel reads little-endian ELF64".into(),
            ));
        }
        Some(order) => {
            return Err(unsupported(format!(
                "ELF with unknown byte order {order} is not supported; damsel reads \
                 little-endian ELF64"
            )));
        }
    }
    let half = |at: usize| {
        bytes
            .get(at..at + 2)
            .map(|half| u16::from_le_bytes([half[0], half[1]]))
    };
    if let Some(machine) = half(E_MACHINE)
        && !matches!(machine, EM_X86_64 | EM_AARCH64)
    {
        return Err(CliRunError::command(
            "unsupported_architecture",
            format!("unsupported ELF machine {machine}; damsel reads ELF64 for x86_64 and arm64"),
        ));
    }
    // An upload of an object file stays refused; a project made from one
    // is served at the addresses the loader lays its sections out at.
    if linking == Linking::Linked && half(E_TYPE) == Some(ET_REL) {
        return Err(unsupported(
            "an ELF object file that is not linked (ET_REL) is not supported; damsel reads \
             executables and shared objects"
                .into(),
        ));
    }
    Ok(())
}

/// Whether an upload of a file that starts with `prefix` passes the ELF
/// header checks: the refusal an upload of the whole file gets, decided
/// from its first bytes.
pub(super) fn check_uploaded_elf_header(prefix: &[u8]) -> Result<(), CliRunError> {
    check_elf_header(prefix, Linking::Linked)
}

/// A part of an ELF image that the image routes treat as a section.
pub(super) struct Region<'a> {
    pub(super) name: Cow<'a, str>,
    pub(super) address: u64,
    pub(super) size: u64,
    pub(super) executable: bool,
    /// `SHT_NOBITS`: the file holds no bytes for it by design.
    pub(super) nobits: bool,
}

impl Region<'_> {
    fn end(&self) -> u64 {
        self.address.saturating_add(self.size)
    }

    fn holds(&self, address: u64) -> bool {
        (self.address..self.end()).contains(&address)
    }
}

/// `.tbss` and its kin: thread-local sections with no bytes, which take no
/// room in the image and lie over the section that follows them.
fn is_tls_no_bits(name: &str) -> bool {
    name == ".tbss" || name.starts_with(".tbss.")
}

/// `sh_type` of a section the file holds no bytes for.
const SHT_NOBITS: u32 = 8;

/// The sections of an ELF image as the image routes and the page see them:
/// the sections that are part of the loaded image and have a size. A
/// section that is not allocated (`.symtab`, `.debug_*`) has no address,
/// and `.tbss` shares its address with the next section, so neither is
/// listed. An image with no section headers gets one entry per `PT_LOAD`
/// segment, named `load@0x<address>`, so that its code can still be
/// listed. Where two entries hold an address, the first one answers.
pub(super) fn elf_regions(image: &ElfImage) -> Vec<Region<'_>> {
    let sections: Vec<Region<'_>> = image
        .sections
        .iter()
        .filter(|section| section.allocated && section.size > 0 && !is_tls_no_bits(&section.name))
        .map(|section| Region {
            name: Cow::Borrowed(section.name.as_str()),
            address: section.address,
            size: section.size,
            executable: section.executable,
            nobits: section.sh_type == SHT_NOBITS,
        })
        .collect();
    if !sections.is_empty() {
        return sections;
    }
    image
        .segments
        .iter()
        .filter(|segment| segment.kind == "load" && segment.size > 0)
        .map(|segment| Region {
            name: Cow::Owned(format!("load@{:#x}", segment.address)),
            address: segment.address,
            size: segment.size,
            executable: segment.executable,
            nobits: false,
        })
        .collect()
}

/// The section a client shows first: `.text`, else the first with code,
/// else the first.
fn default_region<'a, 'b>(regions: &'a [Region<'b>]) -> Option<&'a Region<'b>> {
    regions
        .iter()
        .find(|region| region.name == ".text")
        .or_else(|| regions.iter().find(|region| region.executable))
        .or_else(|| regions.first())
}

/// The image summary of an ELF, with the members of the Mach-O summary. An
/// ELF section has no segment name: `segmentName` is empty and `shortName`
/// is the name. `entryPoint` is `e_entry`, null when that is 0.
fn elf_payload(image_id: &str, file_name: &str, image: &ElfImage) -> serde_json::Value {
    const E_ENTRY: std::ops::Range<usize> = 0x18..0x20;
    let entry_point = image
        .slice_bytes()
        .get(E_ENTRY)
        .and_then(|bytes| bytes.try_into().ok())
        .map(u64::from_le_bytes)
        .filter(|address| *address != 0);
    let regions = elf_regions(image);
    let sections = regions
        .iter()
        .map(|region| {
            json!({
                "name": region.name,
                "shortName": region.name,
                "segmentName": "",
                "address": format!("{:#x}", region.address),
                "size": format!("{:#x}", region.size),
                "executable": region.executable,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "imageId": image_id,
        "fileName": file_name,
        "architecture": image.architecture.to_string(),
        "entryPoint": entry_point.map(|address| format!("{address:#x}")),
        "sections": sections,
        "defaultSection": default_region(&regions).map(|region| region.name.as_ref()),
    })
}

/// The symbols of an ELF image that name a place in it: defined, named,
/// not an AArch64 mapping symbol (`$x`, `$d`, `$x.<n>`), and at an
/// address inside a section of the image summary. The value of a file
/// name or an absolute symbol is no address, and that of a thread-local
/// symbol is an offset into the TLS block; the resolve route has the same
/// rule (`ServedImage::symbol_addresses`).
fn elf_symbols(image: &ElfImage) -> impl Iterator<Item = &ElfSymbol> {
    let mapping = |name: &str| {
        ["$x", "$d"].iter().any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    };
    let places: Vec<std::ops::Range<u64>> = elf_regions(image)
        .iter()
        .map(|region| region.address..region.end())
        .collect();
    image.symbols.iter().filter(move |symbol| {
        symbol.defined
            && !symbol.name.is_empty()
            && !mapping(&symbol.name)
            && places.iter().any(|place| place.contains(&symbol.address))
    })
}

/// The symbol a name stands for. An ELF can define one name at several
/// addresses (static functions of different files): then the one at `at`,
/// else the first.
fn elf_symbol<'a>(image: &'a ElfImage, name: &str, at: Option<u64>) -> Option<&'a ElfSymbol> {
    let mut named = elf_symbols(image).filter(|symbol| symbol.name == name);
    let first = named.next()?;
    match at {
        Some(at) if first.address != at => {
            named.find(|symbol| symbol.address == at).or(Some(first))
        }
        _ => Some(first),
    }
}

/// The address of the symbol a name stands for.
pub(super) fn elf_symbol_address(image: &ElfImage, name: &str) -> Option<u64> {
    elf_symbol(image, name, None).map(|symbol| symbol.address)
}

/// Where the code that starts at `start` ends: after the size of the
/// symbol there when the image has one, else at the next symbol of the
/// section, else at the end of the section.
fn elf_symbol_end(image: &ElfImage, start: u64, region: &Region<'_>) -> u64 {
    let size = elf_symbol_size(image, start);
    let end = if size > 0 {
        start.saturating_add(size)
    } else {
        elf_symbols(image)
            .map(|symbol| symbol.address)
            .filter(|address| *address > start && region.holds(*address))
            .min()
            .unwrap_or(region.end())
    };
    end.min(region.end())
}

/// The largest size the image has for a symbol at `start`; 0 for none.
fn elf_symbol_size(image: &ElfImage, start: u64) -> u64 {
    elf_symbols(image)
        .filter(|symbol| symbol.address == start)
        .map(|symbol| symbol.size)
        .max()
        .unwrap_or(0)
}

/// The file bytes of an ELF image from `address`, at most `length` of
/// them: fewer where the file bytes of the `PT_LOAD` segment end or the
/// file itself ends before them, and none where no segment maps the
/// address. In an object file the sections the loader lays out map the
/// addresses, and the bytes have the relocations it applies written in.
pub(super) fn elf_bytes(image: &ElfImage, address: u64, length: usize) -> &[u8] {
    image.bytes_from_vaddr(address, length)
}

fn address_not_mapped(address: u64) -> CliRunError {
    CliRunError::command(
        "address_not_mapped",
        format!("address {address:#x} is not mapped"),
    )
}

/// The listing of an ELF image for the disassemble route: the answer of
/// the Mach-O route, for x86_64 and arm64 code.
///
/// A section target is a section of the image summary. A symbol target
/// ends with its symbol (see `elf_symbol_end`); an address target ends
/// with its section. `window` is read as for a Mach-O: `from` moves the
/// start, and one of `to`, `bytes` and `limit` ends the listing early. A
/// row is listed when it starts before the end, so the last row of a
/// byte window can reach past it; `end_address` is the address after the
/// last row and a client continues from there.
///
/// Errors (400): `section_not_found`, `symbol_not_found`,
/// `address_not_mapped` for an address in no section, `invalid_args` for
/// a window that cannot be, and `no_file_bytes` where the file holds no
/// bytes for the place (`.bss`, or a file with no program headers).
///
/// Not done for an ELF: recovered values (`includeValueFlow`) are always
/// empty, and `analysis` (`includeAnalysis`) is only sent for arm64; the
/// block analysis reads arm64 mnemonics.
pub(super) fn elf_disassembly(
    image: &ElfImage,
    labels: &output::RowLabels,
    kind: TargetKind,
    value: &str,
    window: &DisasmWindow,
    options: &DisasmOptions,
) -> Result<String, CliRunError> {
    let invalid = |message: &str| CliRunError::invalid_args(message);
    let (from, to, bytes, limit) = (window.from, window.to, window.bytes, window.limit);
    if limit == Some(0) {
        return Err(invalid("`limit` must be greater than 0"));
    }
    if bytes == Some(0) {
        return Err(invalid("`bytes` must be greater than 0"));
    }
    if bytes.is_some() && limit.is_some() {
        return Err(invalid("`bytes` cannot be combined with `limit`"));
    }
    if to.is_some() && (bytes.is_some() || limit.is_some()) {
        return Err(invalid("`to` cannot be combined with `bytes` or `limit`"));
    }

    let regions = elf_regions(image);
    let region_at = |address: u64| {
        regions
            .iter()
            .find(|region| region.holds(address))
            .ok_or_else(|| address_not_mapped(address))
    };
    // The target: its name, where it starts and where it ends.
    let (mut target, mut start, mut end) = match kind {
        TargetKind::Section => {
            let region = regions
                .iter()
                .find(|region| region.name == value)
                .ok_or_else(|| {
                    CliRunError::command("section_not_found", format!("section not found: {value}"))
                })?;
            (region.name.to_string(), region.address, region.end())
        }
        TargetKind::Symbol => {
            let symbol = elf_symbol(image, value, None).ok_or_else(|| {
                CliRunError::command("symbol_not_found", format!("symbol not found: {value}"))
            })?;
            let region = region_at(symbol.address)?;
            (
                symbol.name.clone(),
                symbol.address,
                elf_symbol_end(image, symbol.address, region),
            )
        }
        TargetKind::Address => {
            let address = parse_address(value).map_err(|error| {
                CliRunError::invalid_args(format!("invalid address value `{value}`: {error}"))
            })?;
            (format!("{address:#x}"), address, region_at(address)?.end())
        }
    };
    if let Some(from) = from
        && !matches!(kind, TargetKind::Address)
    {
        (target, start, end) = (format!("{from:#x}"), from, region_at(from)?.end());
    }
    if to.is_some_and(|to| to <= start) {
        return Err(invalid("`to` must be greater than the decode start"));
    }
    let window_end = match (to, bytes) {
        (Some(to), _) => Some(to),
        (None, Some(bytes)) => Some(
            start
                .checked_add(bytes as u64)
                .ok_or_else(|| invalid("decode window overflows address space"))?,
        ),
        (None, None) => None,
    };
    // Rows start before `stop`.
    let stop = end.min(window_end.unwrap_or(u64::MAX));
    let arm64 = matches!(
        image.architecture,
        Architecture::Arm64 | Architecture::Arm64e
    );

    // The bytes to decode. An x86_64 instruction that starts before the
    // end of a byte window can end after it, so the read goes one
    // instruction further, never past the target. An arm64 instruction
    // that the window cuts is not listed, as in a Mach-O listing.
    let longest: usize = if arm64 { 4 } else { 15 };
    let read_end = match window_end {
        Some(_) if !arm64 => stop.saturating_add(longest as u64 - 1).min(end),
        _ => stop,
    };
    let mut length = usize::try_from(read_end.saturating_sub(start)).unwrap_or(usize::MAX);
    if let Some(limit) = limit {
        length = length.min(limit.saturating_mul(longest));
    }
    let code = elf_bytes(image, start, length);
    if code.is_empty() {
        return Err(CliRunError::command(
            "no_file_bytes",
            format!("the file holds no bytes for {target} at {start:#x}"),
        ));
    }
    let mut instructions = image
        .decode(code, start)
        .map_err(|error| CliRunError::command("decode_error", format!("decode error: {error}")))?;
    let after = |instruction: &DecodedInstruction| {
        instruction
            .address
            .saturating_add(u64::from(instruction.size))
    };
    instructions.retain(|instruction| {
        if arm64 {
            after(instruction) <= stop
        } else {
            instruction.address < stop
        }
    });
    if let Some(limit) = limit {
        instructions.truncate(limit);
    }

    let end_address = instructions.last().map_or(start, after);
    let decoded_bytes = usize::try_from(end_address.saturating_sub(start)).unwrap_or(usize::MAX);
    // The window is used up when the rows reach its end, or when less
    // than one arm64 instruction of it is left.
    let reached = end_address >= stop
        || (arm64 && window_end.is_some() && stop - end_address < longest as u64);
    // The same names as the Mach-O route's stop reasons, for the same
    // ends: a window that reaches past its target is clipped.
    let stop_reason = if limit.is_some_and(|limit| instructions.len() >= limit) {
        "InstructionLimitReached"
    } else if reached {
        match window_end {
            Some(window_end) if window_end > end => "WindowClipped",
            Some(_) => "ByteLimitReached",
            None => "TargetRangeEnd",
        }
    } else if start.saturating_add(code.len() as u64) < stop {
        // The file's bytes end before the target does.
        "InputExhausted"
    } else {
        "DecodeHalt"
    };

    for instruction in &mut instructions {
        if !options.include_annotations {
            instruction.annotations.clear();
            continue;
        }
        // The symbols at the row and at the places it refers to.
        let mut names: Vec<Annotation> = labels
            .at(instruction.address)
            .map(|name| Annotation::Symbol(name.to_string()))
            .collect();
        for reference in &instruction.references {
            if let Reference::Call { target }
            | Reference::Branch { target }
            | Reference::Page { target }
            | Reference::Data { target } = reference
            {
                names.extend(labels.at(*target).map(|name| Annotation::TargetSymbol {
                    address: *target,
                    name: name.to_string(),
                }));
            }
        }
        for name in names {
            if !instruction.annotations.contains(&name) {
                instruction.annotations.push(name);
            }
        }
    }

    let analysis = (options.include_analysis && arm64).then(|| {
        damsel_macho::analyze_disassembly(target.clone(), start, end_address, &instructions)
    });
    let view = output::DisassemblyView {
        target: &target,
        start_address: start,
        bytes_len: window_end.map_or(decoded_bytes, |window_end| {
            usize::try_from(window_end.saturating_sub(start)).unwrap_or(usize::MAX)
        }),
        decoded_bytes,
        end_address,
        instruction_count: instructions.len(),
        stop_reason: stop_reason.to_string(),
        window_end,
        instructions: &instructions,
        analysis: analysis.as_ref(),
    };
    Ok(output::render_disassembly_json_for_gui(
        view,
        output::DisassemblyRenderOptions {
            include_annotations: options.include_annotations,
            include_references: true,
            include_values: options.include_value_flow,
        },
        false,
        labels,
        |row| {
            let offset = usize::try_from(row.address.checked_sub(start)?).ok()?;
            code.get(offset..offset.checked_add(usize::from(row.size))?)
        },
    ))
}

/// The bytes of an ELF image for the hex route, with the Mach-O route's
/// answer and errors. `address` defaults to the start of the default
/// section.
pub(super) fn elf_hex(
    image: &ElfImage,
    address: Option<u64>,
    length: u64,
) -> Result<serde_json::Value, ApiError> {
    let regions = elf_regions(image);
    let address = match address {
        Some(address) => address,
        None => default_region(&regions)
            .map(|region| region.address)
            .ok_or_else(|| ApiError::not_found("hex_unavailable", "no text section"))?,
    };
    let Some(region) = regions.iter().find(|region| region.holds(address)) else {
        return Err(ApiError::not_found(
            "address_unmapped",
            format!("{address:#x} is not inside any section"),
        ));
    };
    let wanted = length.min(region.end() - address);
    let bytes = elf_bytes(
        image,
        address,
        usize::try_from(wanted).unwrap_or(usize::MAX),
    );
    if bytes.is_empty() && wanted > 0 {
        return Err(ApiError::not_found(
            "hex_unavailable",
            "section bytes unreadable",
        ));
    }
    Ok(json!({
        "address": format!("{address:#x}"),
        "section": region.name,
        "length": bytes.len(),
        "data": super::base64_encode(bytes),
    }))
}

/// The function of an ELF image that starts at `start`, lifted.
///
/// Where it ends:
///
/// 1. Where the image has a size for the symbol at `start`: after it.
/// 2. Else, with the stored bound of a project (`bound`: its exclusive
///    end and the start of the next function, if any): at the next
///    function start or the end of the section, or at the end of the
///    bound if that is further. The bound alone is not taken for the end:
///    a bound of an older analysis ends at the first return, and a newer
///    one still does where nothing says that the function goes on.
/// 3. Else at the next symbol of the section or the end of the section
///    (see `elf_symbol_end`).
///
/// A function that is over the limits that way (`lift_within_limits`)
/// and has a stored bound that ends earlier is lifted to the end of the
/// bound instead: a function that may be cut is better than none. The
/// answer has no member that could say so; a cut function ends in a
/// block with the terminator `window_end` unless the cut is at a return.
///
/// Errors: `address_not_mapped` for a start in no section,
/// `function_too_large` for a function over the limits, and
/// `function_not_found` where the file holds no bytes for it.
pub(super) fn elf_function(
    image: &ElfImage,
    start: u64,
    bound: Option<(u64, Option<u64>)>,
) -> Result<damsel_decomp::IrFunction, CliRunError> {
    let regions = elf_regions(image);
    let region = regions
        .iter()
        .find(|region| region.holds(start))
        .ok_or_else(|| address_not_mapped(start))?;
    let end = match bound {
        Some((bound_end, next_start)) if elf_symbol_size(image, start) == 0 => {
            bound_end.max(next_start.map_or(region.end(), |next| next.min(region.end())))
        }
        _ => elf_symbol_end(image, start, region),
    };
    match elf_lift(image, start, end) {
        Err(error) if error.code == "function_too_large" => match bound {
            Some((bound_end, _)) if bound_end < end => elf_lift(image, start, bound_end),
            _ => Err(error),
        },
        lifted => lifted,
    }
}

/// The code of an ELF image from `start` to `end`, lifted as one function.
fn elf_lift(
    image: &ElfImage,
    start: u64,
    end: u64,
) -> Result<damsel_decomp::IrFunction, CliRunError> {
    let length = end.saturating_sub(start);
    if length > MAX_FUNCTION_BYTES {
        return Err(function_too_large(start, format!("{length:#x} bytes")));
    }
    let code = elf_bytes(image, start, usize::try_from(length).unwrap_or(usize::MAX));
    let mut instructions = image
        .decode(code, start)
        .map_err(|error| CliRunError::command("engine_error", error.to_string()))?;
    image.target_names().annotate(&mut instructions);
    if instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            format!("function bytes at {start:#x} are unreadable"),
        ));
    }
    lift_within_limits(image.architecture, &instructions)
}

/// The function a target of the decompile and cfg image routes names,
/// lifted: an address, or a symbol. Of several symbols with the name, the
/// one at `from` (the request's `window.from`) is meant.
pub(super) fn elf_target_function(
    image: &ElfImage,
    kind: TargetKind,
    value: &str,
    from: Option<u64>,
) -> Result<damsel_decomp::IrFunction, CliRunError> {
    let start = match kind {
        TargetKind::Address => parse_address(value).map_err(|error| {
            CliRunError::invalid_args(format!("invalid address `{value}`: {error}"))
        })?,
        TargetKind::Section | TargetKind::Symbol => {
            elf_symbol(image, value, from)
                .ok_or_else(|| {
                    CliRunError::command("symbol_not_found", format!("symbol not found: {value}"))
                })?
                .address
        }
    };
    elf_function(image, start, None)
}
