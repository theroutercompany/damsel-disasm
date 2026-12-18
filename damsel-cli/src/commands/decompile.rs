use super::annotate::annotation_actor;
use super::common::{
    AnalysisProjectMetaShim, CliRunError, ProjectImageSource, analyzer_version, is_elf_file,
    load_project_image, map_macho_error, map_store_error, project_image_source, project_json,
    resolve_project_dir,
};
use crate::output;
use clap::Args;
use damsel_core::BinaryImage;
use damsel_macho::{AnnotationTables, disassemble_v2, disassemble_v2_with_tables};
use damsel_project::FunctionEntry;
use std::path::PathBuf;

/// The project's user types (plan feature 7, slice 2) from the type
/// annotations the lookups read, through the catalog's own parser. A
/// project with a fresh index and no type annotation reads no fact.
fn project_type_table(
    lookup: &damsel_project::FunctionLookup<'_>,
) -> Result<damsel_recon_catalog::types::TypeTable, CliRunError> {
    let annotations = lookup.tag_annotations().map_err(map_store_error)?;
    Ok(damsel_recon_catalog::types::TypeTable::from_annotations(
        annotations,
    ))
}

/// Convert a project's type table into renderer hints (plan feature 7,
/// slice 2): bindings whose struct is declared survive; dangling ones
/// are dropped, never guessed.
fn project_type_hints(table: &damsel_recon_catalog::types::TypeTable) -> damsel_decomp::TypeHints {
    let mut hints = damsel_decomp::TypeHints::new();
    for (base, struct_name) in &table.bindings {
        let Some(decl) = table.structs.get(struct_name) else {
            continue;
        };
        hints.bind(
            base,
            decl.fields
                .iter()
                .map(|field| damsel_decomp::StructFieldHint {
                    offset: field.offset,
                    field_name: field.field_name.clone(),
                })
                .collect(),
        );
    }
    hints
}

/// Lifted result shared by the CLI renderer and the MCP in-process tool.
pub(crate) struct DecompiledFunction {
    pub pseudocode: damsel_decomp::Pseudocode,
    pub frame: serde_json::Value,
    pub unknown_count: usize,
}

/// An engine request for `target` with `limit`, annotations on.
fn disassembly_request(
    target: damsel_core::DisassemblyTarget,
    limit: damsel_core::DisassemblyLimit,
) -> damsel_core::DisassemblyRequestV2 {
    damsel_core::DisassemblyRequestV2 {
        target,
        range: None,
        limit,
        options: damsel_core::DisassemblyOptions {
            include_annotations: true,
            include_value_flow: false,
        },
    }
}

/// The engine's window for a selector: a `0x` address or a symbol name,
/// decoded to the end of its section or symbol.
fn selector_request(selector: &str) -> Result<damsel_core::DisassemblyRequestV2, CliRunError> {
    let target = if let Some(hex) = selector.strip_prefix("0x") {
        damsel_core::DisassemblyTarget::Address(
            u64::from_str_radix(hex, 16).map_err(|_| CliRunError::invalid_args("bad address"))?,
        )
    } else {
        damsel_core::DisassemblyTarget::Symbol(selector.to_string())
    };
    Ok(disassembly_request(
        target,
        damsel_core::DisassemblyLimit::Unlimited,
    ))
}

/// Disassemble `request`, lift and render it; with `hints`, through the
/// typed renderer. Returns the start address of the window too. With
/// `tables` (built from `image`) the request does not build its own.
fn lift_request(
    image: &BinaryImage,
    tables: Option<&AnnotationTables>,
    request: &damsel_core::DisassemblyRequestV2,
    selector: &str,
    hints: Option<&damsel_decomp::TypeHints>,
) -> Result<(DecompiledFunction, u64), CliRunError> {
    let result = match tables {
        Some(tables) => disassemble_v2_with_tables(image, tables, request),
        None => disassemble_v2(image, request),
    }
    .map_err(map_macho_error)?;
    if result.instructions.is_empty() {
        return Err(CliRunError::command(
            "function_not_found",
            selector.to_string(),
        ));
    }
    let function = damsel_decomp::lift_arm64(&result.instructions);
    let pseudocode = match hints {
        Some(hints) => {
            damsel_decomp::render_pseudocode_with_types(&function, Some(selector), hints)
        }
        None => damsel_decomp::render_pseudocode(&function, Some(selector)),
    };
    Ok((
        DecompiledFunction {
            frame: serde_json::to_value(damsel_decomp::analyze_stack_frame(&function))
                .unwrap_or_default(),
            unknown_count: function.unknown_count,
            pseudocode,
        },
        result.start_address,
    ))
}

/// Decompile one function from an already-materialized image (the
/// server and the MCP tools; the MCP server keeps the image cached across
/// calls). The window is the engine's selector window; the CLI's
/// `decompile` uses the stored function bound instead.
pub(crate) fn decompile_project_function(
    image: &BinaryImage,
    selector: &str,
) -> Result<DecompiledFunction, CliRunError> {
    decompile_project_function_with(image, None, selector)
}

/// `decompile_project_function` with the lookup tables of a server that
/// keeps them with its image.
pub(crate) fn decompile_project_function_with(
    image: &BinaryImage,
    tables: Option<&AnnotationTables>,
    selector: &str,
) -> Result<DecompiledFunction, CliRunError> {
    lift_request(image, tables, &selector_request(selector)?, selector, None)
        .map(|(decompiled, _)| decompiled)
}

/// `decompile_project_function` for a function the server has sized
/// itself: the `length` bytes at `start`, rendered as the function `name`.
/// With the lookup tables of a server that keeps them with its image.
pub(crate) fn decompile_project_window_with(
    image: &BinaryImage,
    tables: Option<&AnnotationTables>,
    start: u64,
    length: usize,
    name: &str,
) -> Result<DecompiledFunction, CliRunError> {
    let request = disassembly_request(
        damsel_core::DisassemblyTarget::Address(start),
        damsel_core::DisassemblyLimit::Bytes(length),
    );
    lift_request(image, tables, &request, name, None).map(|(decompiled, _)| decompiled)
}

/// A parsed steering assertion: register = value, optionally pinned at
/// an instruction site (`x8@0x1004=0x1000`). Site-less assertions apply
/// at the function entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SteeringAssertion {
    register: String,
    value: u64,
    site: Option<u64>,
}

fn parse_assertion(raw: &str) -> Result<SteeringAssertion, CliRunError> {
    let (target, value) = raw.split_once('=').ok_or_else(|| {
        CliRunError::invalid_args(format!(
            "bad --assert (want REG=VALUE or REG@0xSITE=VALUE): {raw}"
        ))
    })?;
    let value = u64::from_str_radix(value.trim_start_matches("0x"), 16)
        .map_err(|_| CliRunError::invalid_args(format!("bad --assert value: {raw}")))?;
    let (register, site) = match target.split_once('@') {
        Some((register, site)) => (
            register.to_ascii_lowercase(),
            Some(
                u64::from_str_radix(site.trim_start_matches("0x"), 16)
                    .map_err(|_| CliRunError::invalid_args(format!("bad --assert site: {raw}")))?,
            ),
        ),
        None => (target.to_ascii_lowercase(), None),
    };
    if register.is_empty() || !register.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(CliRunError::invalid_args(format!(
            "bad --assert register: {raw}"
        )));
    }
    Ok(SteeringAssertion {
        register,
        value,
        site,
    })
}

/// Persist assertions as user_asserted facts and render them in the
/// pseudocode preamble (steering v1: visible, provenance-carrying pins;
/// D4-feeding structuring arrives with the SSA steering pass).
fn steering_facts(
    store: &mut damsel_project::StoreHandle,
    source_id: i64,
    function_address: u64,
    assertions: &[SteeringAssertion],
    actor: &str,
) -> Result<usize, CliRunError> {
    use damsel_project::{
        AnalysisFact, Confidence, FactKind, FactProvenance, ObjectId, TypedStore,
    };
    let mut written = 0;
    for assertion in assertions {
        let site = assertion.site.unwrap_or(function_address);
        store
            .put_fact(AnalysisFact {
                source_id,
                object_id: Some(ObjectId::new("instruction", format!("{site:#x}"))),
                kind: FactKind::new("value_assert"),
                payload: format!(
                    "{}={:#x}|function={:#x}|register={}",
                    assertion.register, assertion.value, function_address, assertion.register
                ),
                confidence: Confidence::UserAsserted,
                provenance: FactProvenance::analyzer("steer_v1", actor),
            })
            .map_err(map_store_error)?;
        written += 1;
    }
    Ok(written)
}

#[derive(Debug, Args)]
#[group(id = "Decompile")]
#[command(about = "Decompile a function to pseudocode; each line keeps the addresses it came from")]
pub(crate) struct DecompileArgs {
    pub(crate) project: PathBuf,
    #[arg(long, help = "Function name or 0x address")]
    pub(crate) function: Option<String>,
    #[arg(long, help = "Decompile all functions (batch mode)")]
    pub(crate) all: bool,
    #[arg(
        long,
        help = "Output directory for --all (one .pseudo file per function)"
    )]
    pub(crate) out: Option<PathBuf>,
    #[arg(
        long,
        value_name = "REG=VALUE",
        help = "Value assertion (steering): pin a register at a site, e.g. x8=0x1000 or x8@0x1004=0x1000; persisted as user_asserted facts"
    )]
    pub(crate) r#assert: Vec<String>,
    #[arg(
        long,
        help = "Prefix each pseudocode line with the address of the instruction it stands for (text output)"
    )]
    pub(crate) addresses: bool,
}

/// `(start, end)` of a `function_bound` payload; an empty or reversed
/// range is not a window.
fn bound_range(payload: &str) -> Option<(u64, u64)> {
    damsel_project::FunctionBounds::parse_payload(payload).filter(|(start, end)| end > start)
}

/// A slice of the facts read as a [`damsel_project::ProjectStore`] for
/// the annotation helpers; a read copies only the slice.
struct FactView<'a> {
    store: &'a damsel_project::StoreHandle,
    facts: &'a [damsel_project::AnalysisFact],
}

impl damsel_project::ProjectStore for FactView<'_> {
    fn meta(&self) -> Result<damsel_project::AnalysisProjectMeta, damsel_project::StoreError> {
        self.store.meta()
    }

    fn sources(&self) -> Result<Vec<damsel_project::SourceRecord>, damsel_project::StoreError> {
        self.store.sources()
    }

    fn facts(&self) -> Result<Vec<damsel_project::AnalysisFact>, damsel_project::StoreError> {
        Ok(self.facts.to_vec())
    }

    fn facts_of_kinds(
        &self,
        kinds: &[&str],
    ) -> Result<Vec<damsel_project::AnalysisFact>, damsel_project::StoreError> {
        Ok(self
            .facts
            .iter()
            .filter(|fact| kinds.contains(&fact.kind.as_str()))
            .cloned()
            .collect())
    }

    fn export_canonical(&self) -> Result<Vec<u8>, damsel_project::StoreError> {
        self.store.export_canonical()
    }
}

/// The questions the decompile window asks about the functions of the
/// project, answered by [`damsel_project::FunctionLookup`]: from the
/// navigation index, brought up to date first, which reads the one
/// function asked about. An index that cannot be had is an error, not a
/// reason to read the facts. The lookups say what each one holds. The
/// one exception is a fact written straight to the store without an event
/// after the index was built (no damsel command does this): the index stays
/// fresh and does not see it until it is rebuilt.
struct FunctionIndex<'a> {
    lookup: &'a damsel_project::FunctionLookup<'a>,
}

impl FunctionIndex<'_> {
    /// The first function start or bound start above `address`.
    fn next_start_after(&self, address: u64) -> Result<Option<u64>, CliRunError> {
        self.lookup
            .next_start_after(address)
            .map_err(map_store_error)
    }

    /// The function that starts at `address`: a seeded function, or a
    /// stored bound that starts there.
    fn at(&self, address: u64) -> Result<Option<FunctionEntry>, CliRunError> {
        self.lookup.entry_at(address).map_err(map_store_error)
    }

    /// Functions named `name`, at most two (enough to tell one from many).
    fn named(&self, name: &str) -> Result<Vec<FunctionEntry>, CliRunError> {
        self.lookup.entries_named(name, 2).map_err(map_store_error)
    }

    /// The end of the code the seeds record at `address`.
    fn extent_end(&self, address: u64) -> Result<Option<u64>, CliRunError> {
        self.lookup
            .seed_extent_end(address)
            .map_err(map_store_error)
    }

    /// The decompile window of `function`: from its start to the larger
    /// of its stored bound's end and an upper limit, the smallest of
    /// `extent_end` (the code the format records at the start), the next
    /// function or bound start, and `section_end`.
    fn window(
        &self,
        function: &FunctionEntry,
        extent_end: Option<u64>,
        section_end: Option<u64>,
    ) -> Result<Option<(u64, u64)>, CliRunError> {
        let start = function.address;
        let bound_end = function
            .bound
            .as_deref()
            .and_then(bound_range)
            .map(|(_, end)| end);
        let upper = [extent_end, self.next_start_after(start)?, section_end]
            .into_iter()
            .flatten()
            .min();
        let end = match (bound_end, upper) {
            (Some(bound_end), Some(upper)) => Some(bound_end.max(upper)),
            (bound_end, upper) => bound_end.or(upper),
        };
        Ok(end.filter(|end| *end > start).map(|end| (start, end)))
    }

    /// The function whose window contains `address`: the nearest function
    /// or bound start at or below it, if its window reaches `address`.
    fn containing(
        &self,
        address: u64,
        window: impl Fn(&FunctionEntry) -> Result<Option<(u64, u64)>, CliRunError>,
    ) -> Result<Option<FunctionEntry>, CliRunError> {
        let Some(start) = self
            .lookup
            .containing_start(address)
            .map_err(map_store_error)?
        else {
            return Ok(None);
        };
        let Some(function) = self.at(start)? else {
            return Ok(None);
        };
        Ok(window(&function)?
            .filter(|(start, end)| *start <= address && address < *end)
            .map(|_| function))
    }

    /// The typed error for an address that starts no function; `window`
    /// is the decompile window of a function.
    fn no_function_at(
        &self,
        address: u64,
        window: impl Fn(&FunctionEntry) -> Result<Option<(u64, u64)>, CliRunError>,
    ) -> CliRunError {
        let containing = match self.containing(address, window) {
            Ok(containing) => containing,
            Err(error) => return error,
        };
        let message = match containing {
            Some(function) => format!(
                "no function starts at {address:#x}; it is inside the function at {:#x}{}",
                function.address,
                function
                    .name
                    .as_deref()
                    .map(|name| format!(" ({name})"))
                    .unwrap_or_default()
            ),
            None => format!("no function starts at {address:#x}"),
        };
        CliRunError::command("function_not_found", message)
    }
}

fn parse_selector_address(selector: &str) -> Result<Option<u64>, CliRunError> {
    selector
        .strip_prefix("0x")
        .map(|hex| {
            u64::from_str_radix(hex, 16).map_err(|_| CliRunError::invalid_args("bad address"))
        })
        .transpose()
}

/// The stored bound of an ELF function as a range; a missing, empty or
/// reversed bound is a typed error.
fn required_bound(function: &FunctionEntry) -> Result<(u64, u64), CliRunError> {
    let payload = function.bound.as_deref().ok_or_else(|| {
        CliRunError::command(
            "function_not_found",
            format!(
                "function {:#x} has no stored bound; analysis recovered none",
                function.address
            ),
        )
    })?;
    bound_range(payload).ok_or_else(|| {
        CliRunError::command(
            "function_not_found",
            format!(
                "function {:#x} has an empty or malformed stored bound `{payload}`",
                function.address
            ),
        )
    })
}

/// Where the Mach-O lift reads its instructions from.
enum MachoWindow {
    /// `start..end` from the stored function data.
    Range(u64, u64),
    /// The engine's window for the selector: no function of that name in
    /// the project, several, or a start outside every section (the engine
    /// then reports the same error as before).
    Engine,
}

/// The Mach-O decompile window of `function` (see
/// [`FunctionIndex::window`]): the extent is the end of a symbol at the
/// start, its size (preferring a symbol named `preferred_name`), else the
/// next defined symbol in its section, as the engine's symbol window.
/// `None` when the start is outside every section.
fn macho_function_window(
    image: &BinaryImage,
    index: &FunctionIndex<'_>,
    function: &FunctionEntry,
    preferred_name: Option<&str>,
) -> Result<Option<(u64, u64)>, CliRunError> {
    let start = function.address;
    let Some(section) = image.containing_section(start) else {
        return Ok(None);
    };
    let section_end = section.address.saturating_add(section.size);
    let mut sized_end = None;
    let mut next_symbol = None::<u64>;
    let mut symbol_at_start = false;
    for symbol in image.symbols() {
        if !symbol.defined {
            continue;
        }
        if symbol.address == start {
            symbol_at_start = true;
            if symbol.size > 0
                && (sized_end.is_none() || Some(symbol.name.as_str()) == preferred_name)
            {
                sized_end = Some(start.saturating_add(symbol.size));
            }
        } else if symbol.address > start && symbol.address < section_end {
            next_symbol = Some(next_symbol.map_or(symbol.address, |n| n.min(symbol.address)));
        }
    }
    let symbol_end = symbol_at_start.then(|| sized_end.or(next_symbol).unwrap_or(section_end));
    index.window(function, symbol_end, Some(section_end))
}

/// Resolve the Mach-O decompile window.
///
/// Every selector resolves to a function start first: the function or
/// stored bound that starts at an address selector (an address that
/// starts none is a typed error that names the function whose window
/// contains it), or the one function of a name selector, by its project
/// name (a user rename) or else by a symbol of that name. The window then
/// depends on the start only: from there to the larger of the stored
/// bound's end and an upper limit, the smallest of the end of a symbol
/// at the start (its size, else the next symbol in its section, as the
/// engine's symbol window), the next function or bound start, and the
/// section end. A stored bound can be shorter than the function: older
/// recovery ended it at the first return or trap, and projects analyzed
/// then keep such bounds. Code after it that branches reach (more
/// returns, overflow traps) stays in the window, and the next function
/// never enters it. Where recovery stores the whole function, the bound
/// alone decides.
fn macho_window(
    image: &BinaryImage,
    index: &FunctionIndex<'_>,
    selector: &str,
) -> Result<MachoWindow, CliRunError> {
    let function = match parse_selector_address(selector)? {
        Some(address) => match index.at(address)? {
            Some(function) => function,
            None if image.containing_section(address).is_none() => {
                return Err(map_macho_error(damsel_macho::MachoError::AddressNotMapped(
                    address,
                )));
            }
            None => {
                return Err(index.no_function_at(address, |function| {
                    macho_function_window(image, index, function, function.name.as_deref())
                }));
            }
        },
        None => {
            let found = match index.named(selector)?.as_slice() {
                [function] => Some(function.clone()),
                [] => {
                    let mut addresses = image
                        .symbols()
                        .iter()
                        .filter(|symbol| symbol.defined && symbol.name == selector)
                        .map(|symbol| symbol.address);
                    match (addresses.next(), addresses.next()) {
                        (Some(address), None) => index.at(address)?,
                        _ => None,
                    }
                }
                _ => None,
            };
            let Some(function) = found else {
                return Ok(MachoWindow::Engine);
            };
            function
        }
    };
    Ok(
        match macho_function_window(image, index, &function, Some(selector))? {
            Some((start, end)) => MachoWindow::Range(start, end),
            None => MachoWindow::Engine,
        },
    )
}

/// The ELF decompile window of `function` (see [`FunctionIndex::window`]):
/// the extent is the larger of the FDE end and the symbol size at the
/// start; the function needs a stored bound.
fn elf_function_window(
    image: &damsel_elf::ElfImage,
    index: &FunctionIndex<'_>,
    function: &FunctionEntry,
) -> Result<(u64, u64), CliRunError> {
    let (_, bound_end) = required_bound(function)?;
    elf_window_past_bound(image, index, function, bound_end)
}

/// [`elf_function_window`] of a function whose stored bound ends at
/// `bound_end`.
fn elf_window_past_bound(
    image: &damsel_elf::ElfImage,
    index: &FunctionIndex<'_>,
    function: &FunctionEntry,
    bound_end: u64,
) -> Result<(u64, u64), CliRunError> {
    let start = function.address;
    let section_end = image
        .executable_sections()
        .into_iter()
        .find(|section| {
            section.address <= start && start < section.address.saturating_add(section.size)
        })
        .map(|section| section.address.saturating_add(section.size));
    Ok(index
        .window(function, index.extent_end(start)?, section_end)?
        .unwrap_or((start, bound_end)))
}

/// Text rendering of pseudocode lines. `addresses` prefixes each line
/// with its most specific source address in one column: the statement's
/// own instruction where the decompiler records one, else the block
/// start (lines without one are indented to match). Otherwise
/// `legacy_column` keeps the Mach-O column of all source addresses, and
/// without it lines print bare.
fn print_pseudocode_text(
    pseudocode: &damsel_decomp::Pseudocode,
    addresses: bool,
    legacy_column: bool,
) {
    if addresses {
        let column = |line: &damsel_decomp::PseudocodeLine| {
            // The fold line names its instructions in address order; the
            // first is the prologue, the place the function starts.
            let address = if line.kind == "elided" {
                line.source_addresses.first()
            } else {
                line.source_addresses.last()
            };
            address
                .map(|address| format!("{address:#x}"))
                .unwrap_or_default()
        };
        let width = pseudocode
            .lines
            .iter()
            .map(|line| column(line).len())
            .max()
            .unwrap_or(0);
        for line in &pseudocode.lines {
            println!("{:<width$}  {}", column(line), line.text);
        }
    } else if legacy_column {
        for line in &pseudocode.lines {
            let addresses = line
                .source_addresses
                .iter()
                .map(|a| format!("{a:#x}"))
                .collect::<Vec<_>>()
                .join(",");
            println!("{addresses:>10}  {}", line.text);
        }
    } else {
        for line in &pseudocode.lines {
            println!("{}", line.text);
        }
    }
}

pub(crate) fn handle_decompile(
    project: PathBuf,
    selector: &str,
    assertions: &[String],
    addresses: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    // v1 lift path: Mach-O arm64 via the engine inside the function's
    // stored bound. Full project-fact-driven lifting follows with D2/D4.
    let project_dir = resolve_project_dir(&project)?;
    // ELF path (Wave 6.5): decode with the decoder of the file's machine
    // type inside the function's recovered bound. ELF projects never
    // carry a cache descriptor.
    if let Some(ProjectImageSource::File(target)) = project_image_source(&project_dir)?
        && is_elf_file(&target)
    {
        return handle_decompile_elf(project, selector, addresses, output_settings);
    }

    // Steering (plan feature 9): parse every assertion before anything
    // else, so a malformed one writes nothing.
    let mut parsed_assertions = Vec::new();
    for raw in assertions {
        parsed_assertions.push(parse_assertion(raw)?);
    }

    let image = load_project_image(&project_dir)?;
    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let mut store = damsel_project::open_store(
        &project_dir.join("project.db"),
        damsel_project::Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    // User types (plan feature 7, slice 2): declared structs bound to
    // pointer bases refine the pseudocode rendering — `&sp[0x10]`
    // becomes `sp->field` when a field is declared at that offset.
    // The type hints and the function lookups share one lookup, which reads
    // from the navigation index when it is fresh and from the facts
    // otherwise.
    let lookup = damsel_project::FunctionLookup::open(&store).map_err(map_store_error)?;
    let type_hints = project_type_hints(&project_type_table(&lookup)?);
    let typed_decompile = !type_hints.is_empty();
    let hints = typed_decompile.then_some(&type_hints);

    // Resolve and lift the function first; facts are written only once
    // that succeeded.
    let index = FunctionIndex { lookup: &lookup };
    let request = match macho_window(&image, &index, selector)? {
        MachoWindow::Range(start, end) => disassembly_request(
            damsel_core::DisassemblyTarget::Address(start),
            damsel_core::DisassemblyLimit::Bytes(
                usize::try_from(end - start).unwrap_or(usize::MAX),
            ),
        ),
        MachoWindow::Engine => selector_request(selector)?,
    };
    drop(lookup);
    let (decompiled, function_address) = lift_request(&image, None, &request, selector, hints)?;

    // Persist the assertions as user_asserted facts (provenance steer_v1
    // + actor) and surface the pins in the output.
    let mut steer_note = String::new();
    if !parsed_assertions.is_empty() {
        use damsel_project::ProjectStore;
        let source_id = store
            .sources()
            .map_err(map_store_error)?
            .first()
            .map(|record| record.source_id)
            .ok_or_else(|| CliRunError::command("project_not_found", "project has no sources"))?;
        let actor = annotation_actor();
        let written = steering_facts(
            &mut store,
            source_id,
            function_address,
            &parsed_assertions,
            &actor,
        )?;
        steer_note =
            format!(" // steered: {written} assertion(s) persisted (pass steer_v1, actor {actor})");
    }
    drop(store);

    let DecompiledFunction {
        pseudocode,
        frame,
        unknown_count,
    } = decompiled;

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "decompile",
            "typed": typed_decompile,
            "steered": !steer_note.is_empty(),
            "steer_note": if steer_note.is_empty() { serde_json::Value::Null } else { serde_json::json!(steer_note.trim()) },
            "pseudocode": serde_json::to_value(&pseudocode).unwrap_or_default(),
            "frame": frame,
            "unknown_count": unknown_count,
        });
        println!("{}", project_json(value));
    } else {
        if typed_decompile {
            println!(" // types applied: {} binding(s)", type_hints.len());
        }
        if !steer_note.is_empty() {
            println!("{steer_note}");
        }
        print_pseudocode_text(&pseudocode, addresses, true);
    }
    Ok(())
}

/// Whether `selector` can name a function of the ELF project: a defined
/// symbol of the image has the name, or a rename does. Every project name
/// is one of these: a seed's name is a defined symbol's name up to its
/// first `|` (the seed payload's separator), else a rename. A selector
/// equal to the full name of a defined symbol is accepted too, since a
/// symbol name may itself contain `|`. Reads only
/// the annotation facts, and those only when no symbol has the name.
fn elf_name_may_resolve(
    store: &damsel_project::StoreHandle,
    image: &damsel_elf::ElfImage,
    selector: &str,
) -> Result<bool, CliRunError> {
    use damsel_project::ProjectStore;
    if image
        .symbols
        .iter()
        .any(|symbol| {
            symbol.defined
                && (symbol.name == selector || symbol.name.split('|').next() == Some(selector))
        })
    {
        return Ok(true);
    }
    let annotations = store
        .facts_of_kinds(&[damsel_project::ANNOTATION_FACT_KIND])
        .map_err(map_store_error)?;
    let annotations = damsel_project::list_annotations(&FactView {
        store,
        facts: &annotations,
    })
    .map_err(map_store_error)?;
    Ok(annotations.iter().any(|annotation| {
        annotation.kind == damsel_project::AnnotationKind::Rename && annotation.value == selector
    }))
}

/// Whether `selector` names the function at `address` only as the part
/// before `|` of a longer symbol name there, while another defined symbol
/// has `selector` as its whole name. A rename to the cut part, with no
/// symbol of that whole name, still selects the function, and so does a
/// symbol at `address` whose whole name is `selector`. Only a text symbol
/// competes: the seeds are text symbols, so a data symbol names no
/// function.
fn elf_name_is_cut(image: &damsel_elf::ElfImage, address: u64, selector: &str) -> bool {
    let defined = || image.symbols.iter().filter(|symbol| symbol.defined);
    !defined().any(|symbol| symbol.address == address && symbol.name == selector)
        && defined().any(|symbol| {
            symbol.is_text && symbol.name == selector && symbol.address != address
        })
        && defined().any(|symbol| {
            symbol.address == address
                && symbol.name.len() > selector.len()
                && symbol.name.split('|').next() == Some(selector)
        })
}

/// The first function named `selector`, in address order, whose name is
/// not cut (see [`elf_name_is_cut`]). Reads more names while every name
/// read so far is cut, so cut names never hide a later match.
fn elf_first_uncut_named(
    index: &FunctionIndex<'_>,
    image: &damsel_elf::ElfImage,
    selector: &str,
) -> Result<Option<FunctionEntry>, CliRunError> {
    let mut limit = 2usize;
    loop {
        let entries = index
            .lookup
            .entries_named(selector, limit)
            .map_err(map_store_error)?;
        let read = entries.len();
        if let Some(function) = entries
            .into_iter()
            .find(|function| !elf_name_is_cut(image, function.address, selector))
        {
            return Ok(Some(function));
        }
        if read < limit {
            return Ok(None);
        }
        limit = limit.saturating_mul(2);
    }
}

fn handle_decompile_elf(
    project: PathBuf,
    selector: &str,
    addresses: bool,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    use damsel_core::Architecture;
    use damsel_project::{Create, open_store};

    let project_dir = resolve_project_dir(&project)?;
    let target_path = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".damsel"))
        .map(|stem| project_dir.with_file_name(stem));
    let Some(target_path) = target_path.filter(|p| p.is_file()) else {
        return Err(CliRunError::command(
            "project_not_found",
            "decompile requires the target binary next to the project",
        ));
    };
    // The loader takes the architecture from `e_machine` and refuses any
    // machine other than x86_64 and aarch64 (`unsupported_input`).
    let image = damsel_elf::load(&target_path)
        .map_err(|e| CliRunError::command("unsupported_input", e.to_string()))?;

    let meta_for_open = AnalysisProjectMetaShim::meta_for_open(analyzer_version());
    let store = open_store(
        &project_dir.join("project.db"),
        Create::Existing,
        &meta_for_open,
    )
    .map_err(map_store_error)?;

    // A name that cannot resolve is refused before the lookups are opened.
    let address = parse_selector_address(selector).ok().flatten();
    if address.is_none() && !elf_name_may_resolve(&store, &image, selector)? {
        return Err(CliRunError::command(
            "function_not_found",
            selector.to_string(),
        ));
    }

    // Resolve the selector to a function start (by address, by project
    // name, else by symbol name), then take its window.
    let lookup = damsel_project::FunctionLookup::open(&store).map_err(map_store_error)?;
    let index = FunctionIndex { lookup: &lookup };
    let function = match address {
        Some(address) => match index.at(address)? {
            Some(function) => function,
            None => {
                return Err(index.no_function_at(address, |function| {
                    // A function without a usable bound has no window.
                    let Some((_, bound_end)) = function.bound.as_deref().and_then(bound_range)
                    else {
                        return Ok(None);
                    };
                    elf_window_past_bound(&image, &index, function, bound_end).map(Some)
                }));
            }
        },
        None => {
            // A seed's name is its symbol's name up to the first `|`, so
            // `weird` also names the seed of `weird|name`. Such a cut name
            // gives way to a symbol whose whole name is the selector.
            let by_name = elf_first_uncut_named(&index, &image, selector)?;
            let found = match by_name {
                Some(function) => Some(function),
                None => match image
                    .symbols
                    .iter()
                    .filter(|symbol| symbol.defined && symbol.is_text && symbol.name == selector)
                    .map(|symbol| symbol.address)
                    .min()
                {
                    Some(address) => index.at(address)?,
                    None => None,
                },
            };
            found.ok_or_else(|| CliRunError::command("function_not_found", selector.to_string()))?
        }
    };
    let (start, end) = elf_function_window(&image, &index, &function)?;
    drop(lookup);
    drop(store);

    let length = usize::try_from(end - start)
        .map_err(|_| CliRunError::command("function_not_found", "function bound too large"))?;
    let Some(bytes) = image.read_at_vaddr(start, length) else {
        return Err(CliRunError::command(
            "function_not_found",
            "function bytes unreadable",
        ));
    };
    // The decoder and lift of the image's machine; calls to a function
    // symbol, or to an object file's external slot, are named.
    let mut instructions = image
        .decode(bytes, start)
        .map_err(|e| CliRunError::command("engine_error", e.to_string()))?;
    image.target_names().annotate(&mut instructions);
    let function = match image.architecture {
        Architecture::Arm64 | Architecture::Arm64e => damsel_decomp::lift_arm64(&instructions),
        Architecture::X86_64 => damsel_decomp::lift_x86_64(&instructions),
    };
    let pseudocode = damsel_decomp::render_pseudocode(&function, Some(selector));

    if output_settings.format == output::OutputFormat::Json {
        let value = serde_json::json!({
            "command": "decompile",
            "pseudocode": serde_json::to_value(&pseudocode).unwrap_or_default(),
            "unknown_count": function.unknown_count,
        });
        println!("{}", project_json(value));
    } else {
        print_pseudocode_text(&pseudocode, addresses, false);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::bound_range;
    use damsel_project::seed_extent_end;

    #[test]
    fn bound_range_takes_ordered_ranges_only() {
        assert_eq!(
            bound_range("0x1000-0x1018|stop=return"),
            Some((0x1000, 0x1018))
        );
        assert_eq!(bound_range("0x1000-0x1000|stop=return"), None);
        assert_eq!(bound_range("0x1018-0x1000|stop=return"), None);
        assert_eq!(bound_range("garbage"), None);
    }

    #[test]
    fn seed_extents() {
        assert_eq!(
            seed_extent_end(0x1000, "eh_frame|0x1000-0x1040"),
            Some(0x1040)
        );
        assert_eq!(seed_extent_end(0x1000, "eh_frame|0x0ff0-0x1040"), None);
        assert_eq!(
            seed_extent_end(0x1000, "symbol_table|name=f|size=24"),
            Some(0x1018)
        );
        assert_eq!(seed_extent_end(0x1000, "symbol_table|name=f|size=0"), None);
        assert_eq!(seed_extent_end(0x1000, "function_starts"), None);
    }
}
