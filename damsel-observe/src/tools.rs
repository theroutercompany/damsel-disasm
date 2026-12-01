//! What a machine allows for observation: the tracing tools on `PATH`
//! and the kernel settings that limit an unprivileged user.
//!
//! Nothing here changes a setting. The only programs run are the tools
//! themselves, each with its version flag.

use serde::{Serialize, Serializer};
use std::ffi::OsStr;

/// Whether a tool can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    /// On `PATH`, and it printed its version.
    Found,
    /// Not on `PATH`.
    Missing,
    /// On `PATH`, but it did not print a version: it failed to start,
    /// did not answer in time, or is a stand-in that asks for a package.
    Unusable,
}

/// One tracing tool on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolReport {
    pub name: &'static str,
    /// What the observation features use the tool for.
    pub purpose: &'static str,
    pub state: ToolState,
    /// The file that was run.
    pub path: Option<String>,
    pub version: Option<String>,
    /// For an unusable tool: the first line it printed, or why it did
    /// not run.
    pub detail: Option<String>,
    pub install_hint: &'static str,
}

/// Names of the tools `check_tools` looks for, in report order.
pub fn tool_names() -> impl Iterator<Item = &'static str> {
    std::iter::empty()
}

/// The version in the text `tool` prints for its version flag, or
/// `None` when the text is not that tool's version line.
pub fn parse_tool_version(tool: &str, output: &str) -> Option<String> {
    let _ = (tool, output);
    None
}

/// Look for every tool in the directories of `search_path` (the value
/// of `PATH`) and ask each one found for its version.
pub fn check_tools(search_path: Option<&OsStr>) -> Vec<ToolReport> {
    let _ = search_path;
    Vec::new()
}

fn optional_hex<S: Serializer>(value: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => serializer.collect_str(&format_args!("{value:#x}")),
        None => serializer.serialize_none(),
    }
}

/// The kernel settings and the rights of this process that decide what
/// it may observe. `None` is a value that could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct KernelSettings {
    /// `kernel.perf_event_paranoid`.
    pub perf_event_paranoid: Option<i64>,
    /// `kernel.yama.ptrace_scope`; `None` on a kernel without Yama.
    pub ptrace_scope: Option<u32>,
    pub effective_uid: Option<u32>,
    /// Effective capability set as a bit mask.
    #[serde(serialize_with = "optional_hex")]
    pub capabilities: Option<u64>,
}

impl KernelSettings {
    /// The settings of the running system. Every field is `None` where
    /// there is no Linux process file system.
    pub fn read() -> Self {
        Self::parse(None, None, None)
    }

    /// The settings from the text of `/proc/sys/kernel/perf_event_paranoid`,
    /// `/proc/sys/kernel/yama/ptrace_scope` and `/proc/self/status`.
    pub fn parse(
        perf_event_paranoid: Option<&str>,
        ptrace_scope: Option<&str>,
        status: Option<&str>,
    ) -> Self {
        let _ = (perf_event_paranoid, ptrace_scope, status);
        Self {
            perf_event_paranoid: None,
            ptrace_scope: None,
            effective_uid: None,
            capabilities: None,
        }
    }
}

/// The two tiers of ADR-0004.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Unprivileged,
    /// Root, or the `CAP_SYS_PTRACE` and `CAP_PERFMON` capabilities.
    Privileged,
}

/// One thing the observation features do, and whether this process may.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ability {
    pub id: &'static str,
    pub what: &'static str,
    pub allowed: bool,
    /// The setting or right the answer rests on.
    pub reason: String,
    /// For a refused ability: the command that allows it, when there is
    /// one.
    pub unlock: Option<String>,
}

/// What this process may observe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Access {
    pub tier: Tier,
    pub abilities: Vec<Ability>,
    /// How to reach the privileged tier; `None` when already there.
    pub next_tier: Option<String>,
}

/// What `settings` allow.
pub fn access(settings: &KernelSettings) -> Access {
    let _ = settings;
    Access {
        tier: Tier::Unprivileged,
        abilities: Vec::new(),
        next_tier: None,
    }
}
