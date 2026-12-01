//! Print one snapshot of a running process as JSON, and place the
//! program counter of every waiting thread in the file it runs.
//!
//! ```text
//! cargo run -p damsel-observe --example snapshot -- <pid>
//! ```

use damsel_observe::{
    ModuleLayout, ProcessSnapshot, SymbolIndex, module_layout, region_containing, resolve,
    snapshot,
};
use std::collections::HashMap;
use std::process::ExitCode;

/// Segment table and code symbols per file path; `None` for a file that
/// did not load as ELF.
type Modules = HashMap<String, Option<(ModuleLayout, SymbolIndex)>>;

fn place(taken: &ProcessSnapshot, address: u64, modules: &mut Modules) -> serde_json::Value {
    let Some(region) = region_containing(&taken.regions, address) else {
        return serde_json::json!({ "unresolved": "address is not mapped" });
    };
    let Some(path) = region.file_path() else {
        return serde_json::json!({ "unresolved": "memory with no file behind it", "backing": region.backing });
    };
    if region.deleted {
        return serde_json::json!({ "unresolved": "the mapped file was deleted", "module": path });
    }
    let module = modules.entry(path.to_string()).or_insert_with(|| {
        let image = damsel_elf::load(path).ok()?;
        Some((module_layout(&image), SymbolIndex::from_elf(&image)))
    });
    let Some((layout, symbols)) = module else {
        return serde_json::json!({ "unresolved": "the mapped file is not a readable ELF file", "module": path });
    };
    match resolve(&taken.regions, address, layout) {
        Ok(location) => {
            let symbol = symbols.lookup(location.static_address);
            serde_json::json!({
                "module": location.path,
                "static_address": format!("{:#x}", location.static_address),
                "load_bias": format!("{:#x}", location.load_bias),
                "symbol": symbol.as_ref().map(|hit| hit.name.as_str()),
                "symbol_offset": symbol.as_ref().map(|hit| hit.offset),
            })
        }
        Err(error) => serde_json::json!({ "unresolved": error.to_string(), "module": path }),
    }
}

fn main() -> ExitCode {
    let Some(pid) = std::env::args().nth(1).and_then(|arg| arg.parse::<u32>().ok()) else {
        eprintln!("usage: snapshot <pid>");
        return ExitCode::from(2);
    };
    let taken = match snapshot(pid) {
        Ok(taken) => taken,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut modules = Modules::new();
    let waiting: Vec<serde_json::Value> = taken
        .threads
        .iter()
        .filter_map(|thread| {
            let pc = thread.activity.program_counter()?;
            Some(serde_json::json!({
                "tid": thread.tid,
                "name": thread.name,
                "program_counter": format!("{pc:#x}"),
                "location": place(&taken, pc, &mut modules),
            }))
        })
        .collect();
    let report = serde_json::json!({ "snapshot": taken, "waiting": waiting });
    match serde_json::to_string_pretty(&report) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
