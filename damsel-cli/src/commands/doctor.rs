use super::common::{CliRunError, CliRunOutcome};
use crate::output;
use clap::{Args, ValueEnum};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DoctorCheckArg {
    All,
    MachoAnalysis,
    FixtureRebuild,
    FixtureDriftCheck,
    BenchCompile,
    BenchRuntime,
}

impl From<DoctorCheckArg> for output::DoctorCheckTarget {
    fn from(value: DoctorCheckArg) -> Self {
        match value {
            DoctorCheckArg::All => output::DoctorCheckTarget::All,
            DoctorCheckArg::MachoAnalysis => output::DoctorCheckTarget::MachoAnalysis,
            DoctorCheckArg::FixtureRebuild => output::DoctorCheckTarget::FixtureRebuild,
            DoctorCheckArg::FixtureDriftCheck => output::DoctorCheckTarget::FixtureDriftCheck,
            DoctorCheckArg::BenchCompile => output::DoctorCheckTarget::BenchCompile,
            DoctorCheckArg::BenchRuntime => output::DoctorCheckTarget::BenchRuntime,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DoctorRequireStatusArg {
    Supported,
    SupportedWithDegradedFeatures,
}

impl From<DoctorRequireStatusArg> for output::DoctorRequireStatus {
    fn from(value: DoctorRequireStatusArg) -> Self {
        match value {
            DoctorRequireStatusArg::Supported => output::DoctorRequireStatus::Supported,
            DoctorRequireStatusArg::SupportedWithDegradedFeatures => {
                output::DoctorRequireStatus::SupportedWithDegradedFeatures
            }
        }
    }
}

#[derive(Debug, Args)]
#[group(id = "Doctor")]
#[command(
    about = "Report host compatibility and optionally enforce capability thresholds",
    long_about = "Report host compatibility and optionally enforce capability thresholds.\n\n`--check all` validates the CI capability set (`macho-analysis`, `fixture-rebuild`, `fixture-drift-check`, `bench-compile`, `bench-runtime`). Because `fixture-rebuild` is macOS-only and `bench-runtime` is only fully supported on linux arm64, `--check all` is intentionally non-portable across hosts.\n\nCI guidance:\n  macOS runners: `doctor --check macho-analysis --require-status supported`, `doctor --check fixture-rebuild --require-status supported`, `doctor --check fixture-drift-check --require-status supported`, `doctor --check bench-compile --require-status supported`, and `doctor --check bench-runtime --require-status supported-with-degraded-features`\n  linux x86_64 runners: `doctor --check macho-analysis --require-status supported`, `doctor --check fixture-drift-check --require-status supported`, `doctor --check bench-compile --require-status supported`, and `doctor --check bench-runtime --require-status supported-with-degraded-features`\n  linux arm64 runners: `doctor --check macho-analysis --require-status supported`, `doctor --check fixture-drift-check --require-status supported`, `doctor --check bench-compile --require-status supported`, and `doctor --check bench-runtime --require-status supported`\n\nExit codes:\n  0 => success\n  1 => typed command error\n  2 => doctor threshold failure or argument parsing failure\n\nBehavior note:\n  threshold failures still print a doctor report to stdout\n  argument parsing failures come from clap on stderr and do not print a doctor report"
)]
pub(crate) struct DoctorArgs {
    #[arg(
        long,
        value_enum,
        help = "Capability target to enforce; `all` includes macOS-only fixture-rebuild"
    )]
    check: Option<DoctorCheckArg>,
    #[arg(
        long,
        value_enum,
        requires = "check",
        help = "Minimum required capability status (defaults to `supported` when omitted)"
    )]
    require_status: Option<DoctorRequireStatusArg>,
}

pub(crate) fn handle_doctor(
    args: DoctorArgs,
    output_settings: &output::OutputSettings,
) -> Result<CliRunOutcome, CliRunError> {
    let DoctorArgs {
        check,
        require_status,
    } = args;
    let check_request = check.map(|target| output::DoctorCheckRequest {
        target: target.into(),
        require_status: require_status
            .unwrap_or(DoctorRequireStatusArg::Supported)
            .into(),
    });
    let check_outcome = output::print_doctor(output_settings, check_request);
    if check_request.is_some() && check_outcome == output::DoctorCheckOutcome::Failed {
        return Ok(CliRunOutcome::DoctorCheckFailed);
    }
    Ok(CliRunOutcome::Success)
}
