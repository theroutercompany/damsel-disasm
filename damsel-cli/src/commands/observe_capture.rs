//! `damsel observe capture`: a program run under gdb, with the memory it
//! makes executable after writing it saved at that moment.
//!
//! The adapter is `damsel_observe::capture` (the generated gdb script,
//! the limits, reading what the script saved, and the image of each
//! region). This module adds what belongs to the command line: the
//! options, the text output and the error codes.

use super::common::CliRunError;
use super::observe::shown;
use crate::output;
use damsel_observe::capture::{
    CaptureError, CaptureLimits, CaptureReport, CapturedRegion, Ended, run_capture,
};
use serde::Serialize;
use std::ffi::OsString;
use std::path::Path;

/// What the command line asked for.
pub(crate) struct CaptureRequest<'a> {
    pub(crate) program: &'a [OsString],
    pub(crate) out: &'a Path,
    pub(crate) limits: CaptureLimits,
}

fn map_capture_error(error: CaptureError) -> CliRunError {
    let message = error.to_string();
    match error {
        CaptureError::UnsupportedPlatform => CliRunError::command("unsupported_platform", message),
        CaptureError::BadLimit(_) => CliRunError::invalid_args(message),
        CaptureError::ToolMissing { .. } => CliRunError::command("tool_missing", message),
        CaptureError::ToolUnusable(_) | CaptureError::NotStarted(_) => {
            CliRunError::command("tool_failed", message)
        }
        CaptureError::UnsupportedArchitecture(_) => {
            CliRunError::command("unsupported_architecture", message)
        }
        CaptureError::ProgramNotFound(_) => CliRunError::command("program_not_found", message),
        CaptureError::ProgramNotElf64(_) => CliRunError::command("program_not_elf64", message),
        CaptureError::ProgramNotExecutable(_) => {
            CliRunError::command("program_not_executable", message)
        }
        CaptureError::Unwritable(_) => CliRunError::command("capture_unwritable", message),
        CaptureError::Events(_) => CliRunError::command("capture_unreadable", message),
    }
}

#[derive(Serialize)]
struct Whole<'a> {
    command: &'static str,
    tool: &'static str,
    program: Vec<String>,
    out_dir: String,
    limits: &'a CaptureLimits,
    #[serde(flatten)]
    report: &'a CaptureReport,
}

pub(crate) fn handle_capture(
    request: CaptureRequest<'_>,
    output_settings: &output::OutputSettings,
) -> Result<(), CliRunError> {
    let json = output_settings.format == output::OutputFormat::Json;
    if !cfg!(target_os = "linux") {
        return Err(map_capture_error(CaptureError::UnsupportedPlatform));
    }
    if request.program.is_empty() {
        return Err(CliRunError::invalid_args(
            "name a program to run after `--`",
        ));
    }
    let report = run_capture(request.program, request.out, &request.limits, json, true)
        .map_err(map_capture_error)?;
    let whole = Whole {
        command: "observe capture",
        tool: "gdb",
        program: request
            .program
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect(),
        out_dir: request.out.display().to_string(),
        limits: &request.limits,
        report: &report,
    };
    let written = if json {
        write_json(&whole, std::io::stdout().lock())
    } else {
        write_text(&whole, std::io::stdout().lock())
    };
    match written {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            return Err(CliRunError::command(
                "output_failed",
                format!("cannot write the report: {error}"),
            ));
        }
        _ => {}
    }
    // A run that a signal cut short is not a full run: the exit status
    // is the shell's (128 + the signal), after the report is written.
    if let Some(number) = report.interrupted_by_signal {
        std::process::exit(128 + number);
    }
    // gdb ended before the program did: the run is not complete.
    if report.ended == Ended::GdbStopped
        && report.notes.iter().any(|note| note.kind == "gdb_stopped")
    {
        std::process::exit(3);
    }
    Ok(())
}

/// The name of a signal number, for the common ones.
fn signal_name(number: i32) -> &'static str {
    match number {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        _ => "a signal with no common name",
    }
}

fn write_json(whole: &Whole<'_>, out: impl std::io::Write) -> std::io::Result<()> {
    use std::io::Write;
    let mut out = std::io::BufWriter::new(out);
    serde_json::to_writer(&mut out, whole).map_err(std::io::Error::from)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn ended_text(report: &CaptureReport, limits: &CaptureLimits) -> String {
    let status = match (report.exit_status, report.exit_signal) {
        (Some(code), _) => format!("exit status {code}"),
        (None, Some(number)) => format!("ended by signal {number} ({})", signal_name(number)),
        (None, None) => "no exit status".to_string(),
    };
    match report.ended {
        Ended::Exited if report.exit_status.is_none() && report.exit_signal.is_some() => {
            format!("the program was {status}")
        }
        Ended::Exited => format!("the program exited ({status})"),
        Ended::Limit => {
            format!("a limit ended the catching; the program ran on untraced and ended ({status})")
        }
        Ended::Timeout => format!(
            "the time limit of {} s ended the run: gdb and the program were stopped",
            limits.timeout_seconds
        ),
        Ended::Interrupted => format!(
            "damsel was asked to stop (signal {}): gdb and the program were stopped; the exit status is {}",
            report.interrupted_by_signal.map_or_else(
                || "unknown".to_string(),
                |number| format!("{number}, {}", signal_name(number))
            ),
            report
                .interrupted_by_signal
                .map_or_else(|| "0".to_string(), |number| (128 + number).to_string())
        ),
        Ended::GdbStopped => {
            "gdb ended before the program did and before the script said so".to_string()
        }
    }
}

fn frame_text(frame: &damsel_observe::capture::CaptureFrame) -> String {
    let place = match (&frame.module, frame.file_offset) {
        (Some(module), Some(offset)) => format!("{module}+{offset:#x}"),
        _ => format!("{:#x}, in memory with no file", frame.pc),
    };
    match &frame.function {
        Some(function) => format!("{function} ({place})"),
        None => format!("{:#x} ({place})", frame.pc),
    }
}

fn region_lines(region: &CapturedRegion, out: &Path) -> Vec<String> {
    let mut lines = vec![format!(
        "{}. {} by {}: {:#x}, {} bytes{}, {} -> {}, thread {} ({}), process {}",
        region.index,
        serde_json::to_value(region.kind)
            .ok()
            .and_then(|kind| kind.as_str().map(str::to_string))
            .unwrap_or_default(),
        region.syscall,
        region.address,
        region.size,
        if region.truncated {
            format!(" of {}", region.region_size)
        } else {
            String::new()
        },
        region.old_prot,
        region.new_prot,
        region.thread,
        region.thread_name.as_deref().unwrap_or("unnamed"),
        region.pid,
    )];
    if !region.frames.is_empty() {
        lines.push(format!(
            "   called from: {}",
            region
                .frames
                .iter()
                .map(frame_text)
                .collect::<Vec<_>>()
                .join(" <- ")
        ));
    }
    if region.call_failed {
        lines.push(
            "   the call returned an error: the pages did not become executable, so this is not a flip"
                .to_string(),
        );
    }
    if region.changed_after_capture {
        lines.push(
            "   another thread wrote to the pages while the call ran; the saved bytes are the later ones"
                .to_string(),
        );
    }
    lines.push(format!(
        "   bytes: {}",
        out.join(&region.bytes_file).display()
    ));
    match (&region.image_file, &region.problem) {
        (Some(image), _) => {
            let path = out.join(image);
            lines.push(format!("   image: {}", path.display()));
            lines.push(format!(
                "   open it: damsel analyze {path}, then damsel disasm {path}.damsel --at {:#x} --count 20",
                region.address,
                path = path.display(),
            ));
        }
        (None, Some(problem)) => lines.push(format!("   no image: {problem}")),
        (None, None) => lines.push("   no image".to_string()),
    }
    lines
}

fn note_text(note: &damsel_observe::capture::CaptureNote) -> String {
    let mut text = note.kind.clone();
    if let Some(syscall) = &note.syscall {
        text.push_str(&format!(" by {syscall}"));
    }
    if let Some(address) = note.address {
        text.push_str(&format!(" at {address:#x}"));
    }
    if let Some(size) = note.size {
        text.push_str(&format!(", {size} bytes"));
    }
    if let Some(prot) = &note.new_prot {
        text.push_str(&format!(", {prot}"));
    }
    if let Some(limit) = &note.limit {
        text.push_str(&format!(": the limit on {limit}"));
    }
    if let Some(why) = &note.why {
        text.push_str(&format!(": {why}"));
    }
    text
}

fn write_text(whole: &Whole<'_>, out: impl std::io::Write) -> std::io::Result<()> {
    use std::io::Write;
    let report = whole.report;
    let mut out = std::io::BufWriter::new(out);
    let mut line = |text: String| -> std::io::Result<()> {
        // Names and paths come from the program and from gdb.
        out.write_all(shown(&text).as_bytes())?;
        out.write_all(b"\n")
    };
    line(format!(
        "capture: gdb {}, script version {}, {}",
        report
            .gdb_version
            .as_deref()
            .unwrap_or("of unknown version"),
        report.script_version,
        report.arch
    ))?;
    line(format!("program: {}", whole.program.join(" ")))?;
    line(format!("ended: {}", ended_text(report, whole.limits)))?;
    line(format!(
        "saved: {} regions, {} bytes, in {}",
        report.captures.len(),
        report.bytes,
        whole.out_dir
    ))?;
    let dir = Path::new(&whole.out_dir);
    for region in &report.captures {
        for text in region_lines(region, dir) {
            line(text)?;
        }
    }
    if !report.notes.is_empty() {
        line(format!("notes: {}", report.notes.len()))?;
        for note in &report.notes {
            line(format!("  {}", note_text(note)))?;
        }
    }
    if report.lines_left_out > 0 {
        line(format!(
            "note: {} lines of the script's log were not understood or went past a limit",
            report.lines_left_out
        ))?;
    }
    if report.captures.is_empty() {
        line("no memory was made executable after being writable".to_string())?;
    }
    out.flush()
}
