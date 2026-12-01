use super::common::CliRunError;
use crate::{mcp, ui};
use clap::Args;
use std::path::PathBuf;

#[derive(Debug, Args)]
#[group(id = "Ui")]
pub(crate) struct UiArgs {
    #[arg(long, default_value_t = 4317)]
    port: u16,
    #[arg(long)]
    no_open: bool,
}

pub(crate) fn handle_ui(args: UiArgs) -> Result<(), CliRunError> {
    let UiArgs { port, no_open } = args;
    ui::run(ui::UiConfig {
        port,
        open_browser: !no_open,
    })?;
    Ok(())
}

#[derive(Debug, Args)]
#[group(id = "Serve")]
#[command(about = "Run as an MCP server exposing typed analysis tools (Wave 7)")]
pub(crate) struct ServeArgs {
    #[arg(
        long,
        help = "Default project path for tools that accept relative targets"
    )]
    project: Option<PathBuf>,
}

pub(crate) fn handle_serve(args: ServeArgs) -> Result<(), CliRunError> {
    let ServeArgs { project } = args;
    mcp::run_mcp(mcp::McpConfig { project })?;
    Ok(())
}
