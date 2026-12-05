mod cli;
mod commands;
mod debug;
mod frida_bridge;
mod llm_refiner;
mod mcp;
pub mod navigator;
mod output;
mod taint;
mod ui;

pub use cli::main;
#[doc(hidden)]
pub use cli::{clap_command, parse_to_debug};
use commands::common::{
    CliRunError, ProjectImageSource, is_elf_file, load_project_image, map_macho_error,
    parse_address, project_image_source, resolve_project_dir,
};
use commands::decompile::{
    decompile_project_function, decompile_project_function_with, decompile_project_window_with,
};
use commands::disasm::{DisasmFlagArgs, execute_disassembly_with_tables};
