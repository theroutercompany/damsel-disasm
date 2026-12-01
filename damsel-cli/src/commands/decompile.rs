use super::annotate::annotation_actor;
use super::common::{
    AnalysisProjectMetaShim, CliRunError, ProjectImageSource, analyzer_version, is_elf_file,
    load_project_image, map_macho_error, map_store_error, project_image_source, project_json,
    resolve_project_dir,
};
use crate::output;
use clap::Args;
use damsel_core::BinaryImage;
use damsel_macho::disassemble_v2;
use std::path::PathBuf;

/// The project's user types (plan feature 7, slice 2), from facts that
/// were already read: the same table `TypeTable::from_store` builds, so a
/// decompile reads the project's facts once.
fn project_type_table(
    facts: &ReadFacts<'_>,
) -> Result<damsel_recon_catalog::types::TypeTable, CliRunError> {
    use damsel_recon_catalog::types::{StructDecl, TypeTable};
    let mut table = TypeTable::default();
    for annotation in damsel_project::list_annotations(facts).map_err(map_store_error)? {
        if annotation.kind != damsel_project::AnnotationKind::Tag {
            continue;
        }
        if let Some(decl) = StructDecl::parse_payload(&annotation.value) {
            table.structs.insert(decl.name.clone(), decl);
            continue;
        }
        if let Some((register, struct_name)) = bind_payload(&annotation.value) {
            table
                .bindings
                .insert(register.to_ascii_lowercase(), struct_name);
        }
    }
    Ok(table)
}

/// `bind|reg=fp|struct=Frame` → `("fp", "Frame")`, the binding payload
/// `TypeTable::bind` writes.
fn bind_payload(payload: &str) -> Option<(String, String)> {
    let mut parts = payload.split('|');
    if parts.next()? != "bind" {
        return None;
    }
    let register = parts.next()?.strip_prefix("reg=")?.to_string();
    let struct_name = parts.next()?.strip_prefix("struct=")?.to_string();
    if register.is_empty() || struct_name.is_empty() {
        return None;
    }
    Some((register, struct_name))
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
/// typed renderer. Returns the start address of the window too.
fn lift_request(
    image: &BinaryImage,
    request: &damsel_core::DisassemblyRequestV2,
    selector: &str,
    hints: Option<&damsel_decomp::TypeHints>,
) -> Result<(DecompiledFunction, u64), CliRunError> {
    let result = disassemble_v2(image, request).map_err(map_macho_error)?;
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
    lift_request(image, &selector_request(selector)?, selector, None)
        .map(|(decompiled, _)| decompiled)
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
#[command(about = "Decompile a function to provenance-carrying pseudocode (Wave 6 D5)")]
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
        help = "Prefix each pseudocode line with the address of its first source instruction (text output)"
    )]
    pub(crate) addresses: bool,
}

/// `0xSTART-0xEND|stop=...` of a `function_bound` payload as a window.
/// An empty or reversed range is not a window.
fn bound_window(payload: &str) -> Option<(u64, u64)> {
    let range = payload.split('|').next()?;
    let (start, end) = range.split_once('-')?;
    let start = u64::from_str_radix(start.strip_prefix("0x").unwrap_or(start), 16).ok()?;
    let end = u64::from_str_radix(end.strip_prefix("0x").unwrap_or(end), 16).ok()?;
    (end > start).then_some((start, end))
}

/// One function of the project, as the decompile window needs it.
#[derive(Clone)]
struct FunctionEntry {
    address: u64,
    /// The user's rename, else the smallest symbol-table name.
    name: Option<String>,
    /// The stored `function_bound` payload.
    bound: Option<String>,
}

/// The project's facts, read once per decompile, as a
/// [`damsel_project::ProjectStore`] for the summary and annotation
/// helpers (type hints, function names, bounds).
struct ReadFacts<'a> {
    store: &'a damsel_project::StoreHandle,
    facts: Vec<damsel_project::AnalysisFact>,
}

impl<'a> ReadFacts<'a> {
    fn read(store: &'a damsel_project::StoreHandle) -> Result<Self, CliRunError> {
        use damsel_project::ProjectStore;
        Ok(Self {
            store,
            facts: store.facts().map_err(map_store_error)?,
        })
    }
}

impl damsel_project::ProjectStore for ReadFacts<'_> {
    fn meta(&self) -> Result<damsel_project::AnalysisProjectMeta, damsel_project::StoreError> {
        self.store.meta()
    }

    fn sources(&self) -> Result<Vec<damsel_project::SourceRecord>, damsel_project::StoreError> {
        self.store.sources()
    }

    fn facts(&self) -> Result<Vec<damsel_project::AnalysisFact>, damsel_project::StoreError> {
        Ok(self.facts.clone())
    }

    fn export_canonical(&self) -> Result<Vec<u8>, damsel_project::StoreError> {
        self.store.export_canonical()
    }
}

/// The project's functions with their stored bounds, from the facts
/// read once per decompile, sorted by address, plus every bound start.
///
/// The navigation index would answer each lookup with one indexed query,
/// but it writes a `nav.db` beside `project.db`, which `analyze
/// --refresh` and `batch` then refuse to delete; the decompile window
/// does not create it.
struct FunctionIndex {
    functions: Vec<FunctionEntry>,
    /// Bound payloads by start address (the widest of several).
    bounds: std::collections::BTreeMap<u64, String>,
}

impl FunctionIndex {
    fn read(facts: &ReadFacts<'_>) -> Result<Self, CliRunError> {
        // Of several bounds for one function the widest wins, as in the
        // navigation index.
        let mut bounds: std::collections::BTreeMap<u64, (u64, &str)> =
            std::collections::BTreeMap::new();
        for fact in &facts.facts {
            if fact.kind.as_str() != "function_bound" {
                continue;
            }
            let Some(object) = fact.object_id.as_ref().filter(|o| o.kind() == "function") else {
                continue;
            };
            let key = object.key();
            let Ok(address) = u64::from_str_radix(key.strip_prefix("0x").unwrap_or(key), 16) else {
                continue;
            };
            let width = bound_window(&fact.payload).map_or(0, |(start, end)| end - start);
            if bounds.get(&address).is_none_or(|(old, _)| width > *old) {
                bounds.insert(address, (width, fact.payload.as_str()));
            }
        }
        let bounds: std::collections::BTreeMap<u64, String> = bounds
            .into_iter()
            .map(|(address, (_, payload))| (address, payload.to_string()))
            .collect();
        let functions = damsel_project::function_summaries(facts)
            .map_err(map_store_error)?
            .into_iter()
            .map(|summary| FunctionEntry {
                address: summary.address,
                bound: bounds.get(&summary.address).cloned(),
                name: summary.name,
            })
            .collect();
        Ok(Self { functions, bounds })
    }

    /// The first function start or bound start above `address`.
    fn next_start_after(&self, address: u64) -> Option<u64> {
        let index = self.functions.partition_point(|f| f.address <= address);
        let function = self.functions.get(index).map(|f| f.address);
        let bound = self
            .bounds
            .range(address.saturating_add(1)..)
            .next()
            .map(|(start, _)| *start)
            .filter(|_| address < u64::MAX);
        function.into_iter().chain(bound).min()
    }

    /// The function that starts at `address`: a seeded function, or a
    /// stored bound that starts there.
    fn at(&self, address: u64) -> Option<FunctionEntry> {
        match self.functions.binary_search_by_key(&address, |f| f.address) {
            Ok(index) => Some(self.functions[index].clone()),
            Err(_) => self.bounds.get(&address).map(|bound| FunctionEntry {
                address,
                name: None,
                bound: Some(bound.clone()),
            }),
        }
    }

    /// Functions named `name`, at most two (enough to tell one from many).
    fn named(&self, name: &str) -> Vec<&FunctionEntry> {
        self.functions
            .iter()
            .filter(|f| f.name.as_deref() == Some(name))
            .take(2)
            .collect()
    }

    /// The function whose bound contains `address` (the nearest start).
    fn containing(&self, address: u64) -> Option<&FunctionEntry> {
        self.functions
            .iter()
            .filter(|f| {
                f.bound
                    .as_deref()
                    .and_then(bound_window)
                    .is_some_and(|(start, end)| start <= address && address < end)
            })
            .max_by_key(|f| f.address)
    }

    /// The typed error for an address that starts no function.
    fn no_function_at(&self, address: u64) -> CliRunError {
        let message = match self.containing(address) {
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

/// The stored bound of a function as a window; a missing, empty or
/// reversed bound is a typed error.
fn required_window(function: &FunctionEntry) -> Result<(u64, u64), CliRunError> {
    let payload = function.bound.as_deref().ok_or_else(|| {
        CliRunError::command(
            "function_not_found",
            format!(
                "function {:#x} has no stored bound; analysis recovered none",
                function.address
            ),
        )
    })?;
    bound_window(payload).ok_or_else(|| {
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

/// Resolve the Mach-O decompile window.
///
/// The start is a function start: the function or stored bound that
/// starts at an address selector (an address that starts none is a typed
/// error), or the one function of a name selector. The window runs from
/// there to the larger of the stored bound's end and an upper limit, the
/// smallest of the end of a symbol at the start (its size, else the next
/// symbol in its section, as the engine's symbol window), the next
/// function or bound start, and the section end. Recovery ends a bound at
/// the last `ret`, so code after it that branches reach (overflow traps)
/// stays in the window, and the next function never enters it.
fn macho_window(
    image: &BinaryImage,
    index: &FunctionIndex,
    selector: &str,
) -> Result<MachoWindow, CliRunError> {
    let function = match parse_selector_address(selector)? {
        Some(address) => match index.at(address) {
            Some(function) => function,
            None if image.containing_section(address).is_none() => {
                return Err(map_macho_error(damsel_macho::MachoError::AddressNotMapped(
                    address,
                )));
            }
            None => return Err(index.no_function_at(address)),
        },
        None => match index.named(selector).as_slice() {
            [function] => (*function).clone(),
            _ => return Ok(MachoWindow::Engine),
        },
    };
    let start = function.address;
    let Some(section) = image.containing_section(start) else {
        return Ok(MachoWindow::Engine);
    };
    let section_end = section.address.saturating_add(section.size);

    // The engine's symbol window at `start`: the symbol's size, else the
    // next defined symbol in the section.
    let mut sized_end = None;
    let mut next_symbol = None::<u64>;
    let mut symbol_at_start = false;
    for symbol in image.symbols() {
        if !symbol.defined {
            continue;
        }
        if symbol.address == start {
            symbol_at_start = true;
            if symbol.size > 0 && (sized_end.is_none() || symbol.name == selector) {
                sized_end = Some(start.saturating_add(symbol.size));
            }
        } else if symbol.address > start && symbol.address < section_end {
            next_symbol = Some(next_symbol.map_or(symbol.address, |n| n.min(symbol.address)));
        }
    }
    let symbol_end = symbol_at_start.then(|| sized_end.or(next_symbol).unwrap_or(section_end));

    let upper = [symbol_end, index.next_start_after(start), Some(section_end)]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(section_end);
    let bound_end = function
        .bound
        .as_deref()
        .and_then(bound_window)
        .map(|(_, end)| end);
    let end = bound_end.map_or(upper, |bound_end| bound_end.max(upper));
    Ok(MachoWindow::Range(start, end))
}

/// Text rendering of pseudocode lines. `addresses` prefixes each line
/// with the first source address in one column (lines without one are
/// indented to match); otherwise `legacy_column` keeps the Mach-O column
/// of all source addresses, and without it lines print bare.
fn print_pseudocode_text(
    pseudocode: &damsel_decomp::Pseudocode,
    addresses: bool,
    legacy_column: bool,
) {
    if addresses {
        let first = |line: &damsel_decomp::PseudocodeLine| {
            line.source_addresses
                .first()
                .map(|address| format!("{address:#x}"))
                .unwrap_or_default()
        };
        let width = pseudocode
            .lines
            .iter()
            .map(|line| first(line).len())
            .max()
            .unwrap_or(0);
        for line in &pseudocode.lines {
            println!("{:<width$}  {}", first(line), line.text);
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
    // The project's facts are read once and shared by the type hints and
    // the function lookups.
    let facts = ReadFacts::read(&store)?;
    let type_hints = project_type_hints(&project_type_table(&facts)?);
    let typed_decompile = !type_hints.is_empty();
    let hints = typed_decompile.then_some(&type_hints);

    // Resolve and lift the function first; facts are written only once
    // that succeeded.
    let index = FunctionIndex::read(&facts)?;
    drop(facts);
    let request = match macho_window(&image, &index, selector)? {
        MachoWindow::Range(start, end) => disassembly_request(
            damsel_core::DisassemblyTarget::Address(start),
            damsel_core::DisassemblyLimit::Bytes(
                usize::try_from(end - start).unwrap_or(usize::MAX),
            ),
        ),
        MachoWindow::Engine => selector_request(selector)?,
    };
    drop(index);
    let (decompiled, function_address) = lift_request(&image, &request, selector, hints)?;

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

    // Resolve the function (by name or address) and its stored bound.
    let index = FunctionIndex::read(&ReadFacts::read(&store)?)?;
    drop(store);
    let function = match parse_selector_address(selector) {
        Ok(Some(address)) => index
            .at(address)
            .ok_or_else(|| index.no_function_at(address))?,
        _ => index
            .named(selector)
            .first()
            .map(|function| (*function).clone())
            .ok_or_else(|| CliRunError::command("function_not_found", selector.to_string()))?,
    };
    drop(index);
    let (start, end) = required_window(&function)?;

    let length = usize::try_from(end - start)
        .map_err(|_| CliRunError::command("function_not_found", "function bound too large"))?;
    let Some(bytes) = image.read_at_vaddr(start, length) else {
        return Err(CliRunError::command(
            "function_not_found",
            "function bytes unreadable",
        ));
    };
    let instructions = image
        .decode(bytes, start)
        .map_err(|e| CliRunError::command("engine_error", e.to_string()))?;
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
    use super::bound_window;

    #[test]
    fn bound_window_takes_ordered_ranges_only() {
        assert_eq!(
            bound_window("0x1000-0x1018|stop=return"),
            Some((0x1000, 0x1018))
        );
        assert_eq!(bound_window("0x1000-0x1000|stop=return"), None);
        assert_eq!(bound_window("0x1018-0x1000|stop=return"), None);
        assert_eq!(bound_window("garbage"), None);
    }
}
