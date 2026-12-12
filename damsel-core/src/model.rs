use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryFormat {
    MachO,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinarySource {
    File(PathBuf),
    Memory { label: Option<String> },
}

impl BinarySource {
    pub fn file_path(&self) -> Option<&Path> {
        match self {
            Self::File(path) => Some(path.as_path()),
            Self::Memory { .. } => None,
        }
    }

    pub fn memory_label(&self) -> Option<&str> {
        match self {
            Self::File(_) => None,
            Self::Memory { label } => label.as_deref(),
        }
    }

    pub fn default_path(&self) -> PathBuf {
        match self {
            Self::File(path) => path.clone(),
            Self::Memory { label } => label
                .clone()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("<memory>")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Architecture {
    Arm64,
    Arm64e,
    X86_64,
}

impl fmt::Display for Architecture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Arm64 => f.write_str("arm64"),
            Self::Arm64e => f.write_str("arm64e"),
            Self::X86_64 => f.write_str("x86_64"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HostPlatform {
    MacOS,
    Linux,
    Windows,
    Unknown(String),
}

impl HostPlatform {
    pub fn current() -> Self {
        Self::parse(std::env::consts::OS)
    }

    pub fn parse(value: &str) -> Self {
        match normalize_identifier(value).as_str() {
            "macos" | "darwin" | "osx" => Self::MacOS,
            "linux" => Self::Linux,
            "windows" | "win32" | "win64" => Self::Windows,
            _ => Self::Unknown(value.to_string()),
        }
    }

    pub fn raw_identifier(&self) -> Option<&str> {
        match self {
            Self::Unknown(raw) => Some(raw.as_str()),
            _ => None,
        }
    }
}

impl fmt::Display for HostPlatform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MacOS => f.write_str("macos"),
            Self::Linux => f.write_str("linux"),
            Self::Windows => f.write_str("windows"),
            Self::Unknown(value) => f.write_str(value),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HostArchitecture {
    Arm64,
    X86_64,
    Unknown(String),
}

impl HostArchitecture {
    pub fn current() -> Self {
        Self::parse(std::env::consts::ARCH)
    }

    pub fn parse(value: &str) -> Self {
        match normalize_identifier(value).as_str() {
            "arm64" | "aarch64" => Self::Arm64,
            "x8664" | "amd64" => Self::X86_64,
            _ => Self::Unknown(value.to_string()),
        }
    }

    pub fn raw_identifier(&self) -> Option<&str> {
        match self {
            Self::Unknown(raw) => Some(raw.as_str()),
            _ => None,
        }
    }
}

impl fmt::Display for HostArchitecture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Arm64 => f.write_str("arm64"),
            Self::X86_64 => f.write_str("x86_64"),
            Self::Unknown(value) => f.write_str(value),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CapabilityStatus {
    Supported,
    SupportedWithDegradedFeatures,
    Unsupported,
}

impl fmt::Display for CapabilityStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Supported => f.write_str("supported"),
            Self::SupportedWithDegradedFeatures => f.write_str("supported-with-degraded-features"),
            Self::Unsupported => f.write_str("unsupported"),
        }
    }
}

impl CapabilityStatus {
    pub fn is_supported(self) -> bool {
        !matches!(self, Self::Unsupported)
    }

    pub fn is_degraded(self) -> bool {
        matches!(self, Self::SupportedWithDegradedFeatures)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CompatibilityCapability {
    MachoAnalysis,
    FixtureRebuild,
    FixtureDriftCheck,
    Benchmark,
    BenchCompile,
    BenchRuntime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompatibilityCapabilityRole {
    PrimaryInput,
    DerivedSummary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompatibilityHostRule {
    PrimarySupportedHosts,
    MacOSOnly,
    LinuxArm64Only,
    AnyHost,
    DerivedFromInputs,
}

impl CompatibilityHostRule {
    pub fn key(self) -> &'static str {
        match self {
            Self::PrimarySupportedHosts => "primary_supported_hosts",
            Self::MacOSOnly => "macos_only",
            Self::LinuxArm64Only => "linux_arm64_only",
            Self::AnyHost => "any_host",
            Self::DerivedFromInputs => "derived_from_inputs",
        }
    }
}

impl fmt::Display for CompatibilityHostRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompatibilityHostClass {
    PrimarySupported,
    OutsidePrimaryMatrix,
}

impl CompatibilityHostClass {
    pub fn key(self) -> &'static str {
        match self {
            Self::PrimarySupported => "primary_supported",
            Self::OutsidePrimaryMatrix => "outside_primary_matrix",
        }
    }
}

impl fmt::Display for CompatibilityHostClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CompatibilityToolRequirement {
    Xcrun,
    XcrunSdkPathProbe,
    Clang,
    Strip,
    Python3,
    Nm,
    Swiftc,
    Sha256sum,
    Shasum,
    Openssl,
}

impl CompatibilityToolRequirement {
    pub fn key(self) -> &'static str {
        match self {
            Self::Xcrun => "xcrun",
            Self::XcrunSdkPathProbe => "xcrun_sdk_path_probe",
            Self::Clang => "clang",
            Self::Strip => "strip",
            Self::Python3 => "python3",
            Self::Nm => "nm",
            Self::Swiftc => "swiftc",
            Self::Sha256sum => "sha256sum",
            Self::Shasum => "shasum",
            Self::Openssl => "openssl",
        }
    }
}

impl fmt::Display for CompatibilityToolRequirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompatibilityCapabilityPolicy {
    pub capability: CompatibilityCapability,
    pub role: CompatibilityCapabilityRole,
    pub host_rule: CompatibilityHostRule,
    pub required_tools_all: &'static [CompatibilityToolRequirement],
    pub required_tools_any: &'static [CompatibilityToolRequirement],
    pub summary_inputs: &'static [CompatibilityCapability],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompatibilityCapabilityExpectation {
    pub capability: CompatibilityCapability,
    pub status: CapabilityStatus,
    pub reason_codes: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompatibilityVerificationScenario {
    pub id: &'static str,
    pub host_platform: &'static str,
    pub host_architecture: &'static str,
    pub expected_host_class: CompatibilityHostClass,
    pub tools_usable: &'static [(CompatibilityToolRequirement, bool)],
    pub expected_capabilities: &'static [CompatibilityCapabilityExpectation],
    pub expected_overall_status: CapabilityStatus,
    pub expected_issue_codes: &'static [&'static str],
}

impl CompatibilityVerificationScenario {
    pub fn parsed_host_platform(&self) -> HostPlatform {
        HostPlatform::parse(self.host_platform)
    }

    pub fn parsed_host_architecture(&self) -> HostArchitecture {
        HostArchitecture::parse(self.host_architecture)
    }

    pub fn capability_expectation(
        &self,
        capability: CompatibilityCapability,
    ) -> Option<&CompatibilityCapabilityExpectation> {
        self.expected_capabilities
            .iter()
            .find(|expectation| expectation.capability == capability)
    }
}

const NO_TOOL_REQUIREMENTS: &[CompatibilityToolRequirement] = &[];
const REBUILD_REQUIRED_TOOLS_ALL: &[CompatibilityToolRequirement] = &[
    CompatibilityToolRequirement::Xcrun,
    CompatibilityToolRequirement::XcrunSdkPathProbe,
    CompatibilityToolRequirement::Clang,
    CompatibilityToolRequirement::Strip,
    CompatibilityToolRequirement::Python3,
    CompatibilityToolRequirement::Nm,
    CompatibilityToolRequirement::Swiftc,
];
const DRIFT_REQUIRED_TOOLS_ANY: &[CompatibilityToolRequirement] = &[
    CompatibilityToolRequirement::Sha256sum,
    CompatibilityToolRequirement::Shasum,
    CompatibilityToolRequirement::Openssl,
];
const NO_SUMMARY_INPUTS: &[CompatibilityCapability] = &[];
const BENCHMARK_SUMMARY_INPUTS: &[CompatibilityCapability] = &[
    CompatibilityCapability::BenchCompile,
    CompatibilityCapability::BenchRuntime,
];
const COMPATIBILITY_CAPABILITY_POLICIES: [CompatibilityCapabilityPolicy; 6] = [
    CompatibilityCapabilityPolicy {
        capability: CompatibilityCapability::MachoAnalysis,
        role: CompatibilityCapabilityRole::PrimaryInput,
        host_rule: CompatibilityHostRule::PrimarySupportedHosts,
        required_tools_all: NO_TOOL_REQUIREMENTS,
        required_tools_any: NO_TOOL_REQUIREMENTS,
        summary_inputs: NO_SUMMARY_INPUTS,
    },
    CompatibilityCapabilityPolicy {
        capability: CompatibilityCapability::FixtureRebuild,
        role: CompatibilityCapabilityRole::PrimaryInput,
        host_rule: CompatibilityHostRule::MacOSOnly,
        required_tools_all: REBUILD_REQUIRED_TOOLS_ALL,
        required_tools_any: NO_TOOL_REQUIREMENTS,
        summary_inputs: NO_SUMMARY_INPUTS,
    },
    CompatibilityCapabilityPolicy {
        capability: CompatibilityCapability::FixtureDriftCheck,
        role: CompatibilityCapabilityRole::PrimaryInput,
        host_rule: CompatibilityHostRule::AnyHost,
        required_tools_all: NO_TOOL_REQUIREMENTS,
        required_tools_any: DRIFT_REQUIRED_TOOLS_ANY,
        summary_inputs: NO_SUMMARY_INPUTS,
    },
    CompatibilityCapabilityPolicy {
        capability: CompatibilityCapability::Benchmark,
        role: CompatibilityCapabilityRole::DerivedSummary,
        host_rule: CompatibilityHostRule::DerivedFromInputs,
        required_tools_all: NO_TOOL_REQUIREMENTS,
        required_tools_any: NO_TOOL_REQUIREMENTS,
        summary_inputs: BENCHMARK_SUMMARY_INPUTS,
    },
    CompatibilityCapabilityPolicy {
        capability: CompatibilityCapability::BenchCompile,
        role: CompatibilityCapabilityRole::PrimaryInput,
        host_rule: CompatibilityHostRule::PrimarySupportedHosts,
        required_tools_all: NO_TOOL_REQUIREMENTS,
        required_tools_any: NO_TOOL_REQUIREMENTS,
        summary_inputs: NO_SUMMARY_INPUTS,
    },
    CompatibilityCapabilityPolicy {
        capability: CompatibilityCapability::BenchRuntime,
        role: CompatibilityCapabilityRole::PrimaryInput,
        host_rule: CompatibilityHostRule::LinuxArm64Only,
        required_tools_all: NO_TOOL_REQUIREMENTS,
        required_tools_any: NO_TOOL_REQUIREMENTS,
        summary_inputs: NO_SUMMARY_INPUTS,
    },
];
const NO_REASON_CODES: &[&str] = &[];
const REASON_FIXTURE_REBUILD_MACOS_ONLY: &[&str] = &["fixture_rebuild_macos_only"];
const REASON_HOST_NOT_CI_VERIFIED: &[&str] = &["host_not_ci_verified"];
const REASON_HOST_NOT_CI_VERIFIED_FOR_BENCH_COMPILE: &[&str] =
    &["host_not_ci_verified_for_bench_compile"];
const REASON_THROUGHPUT_SMOKE_LINUX_ARM64_ONLY: &[&str] = &["throughput_smoke_linux_arm64_only"];
const REASON_MISSING_USABLE_HASH_TOOL: &[&str] = &["missing_usable_hash_tool"];
const REASON_XCRUN_SDK_PATH_PROBE_FAILED: &[&str] = &["xcrun_sdk_path_probe_failed"];

const TOOLS_ALL_USABLE: &[(CompatibilityToolRequirement, bool)] = &[
    (CompatibilityToolRequirement::Xcrun, true),
    (CompatibilityToolRequirement::XcrunSdkPathProbe, true),
    (CompatibilityToolRequirement::Clang, true),
    (CompatibilityToolRequirement::Strip, true),
    (CompatibilityToolRequirement::Python3, true),
    (CompatibilityToolRequirement::Nm, true),
    (CompatibilityToolRequirement::Swiftc, true),
    (CompatibilityToolRequirement::Sha256sum, true),
    (CompatibilityToolRequirement::Shasum, true),
    (CompatibilityToolRequirement::Openssl, true),
];
const TOOLS_OPENSSL_ONLY: &[(CompatibilityToolRequirement, bool)] = &[
    (CompatibilityToolRequirement::Xcrun, false),
    (CompatibilityToolRequirement::XcrunSdkPathProbe, false),
    (CompatibilityToolRequirement::Clang, false),
    (CompatibilityToolRequirement::Strip, false),
    (CompatibilityToolRequirement::Python3, false),
    (CompatibilityToolRequirement::Nm, false),
    (CompatibilityToolRequirement::Swiftc, false),
    (CompatibilityToolRequirement::Sha256sum, false),
    (CompatibilityToolRequirement::Shasum, false),
    (CompatibilityToolRequirement::Openssl, true),
];
const TOOLS_NO_HASH_BACKEND: &[(CompatibilityToolRequirement, bool)] = &[
    (CompatibilityToolRequirement::Xcrun, true),
    (CompatibilityToolRequirement::XcrunSdkPathProbe, true),
    (CompatibilityToolRequirement::Clang, true),
    (CompatibilityToolRequirement::Strip, true),
    (CompatibilityToolRequirement::Python3, true),
    (CompatibilityToolRequirement::Nm, true),
    (CompatibilityToolRequirement::Swiftc, true),
    (CompatibilityToolRequirement::Sha256sum, false),
    (CompatibilityToolRequirement::Shasum, false),
    (CompatibilityToolRequirement::Openssl, false),
];
const TOOLS_MISSING_SDK_PROBE: &[(CompatibilityToolRequirement, bool)] = &[
    (CompatibilityToolRequirement::Xcrun, true),
    (CompatibilityToolRequirement::XcrunSdkPathProbe, false),
    (CompatibilityToolRequirement::Clang, true),
    (CompatibilityToolRequirement::Strip, true),
    (CompatibilityToolRequirement::Python3, true),
    (CompatibilityToolRequirement::Nm, true),
    (CompatibilityToolRequirement::Swiftc, true),
    (CompatibilityToolRequirement::Sha256sum, true),
    (CompatibilityToolRequirement::Shasum, true),
    (CompatibilityToolRequirement::Openssl, true),
];

const EXPECT_LINUX_ARM64_FULL: &[CompatibilityCapabilityExpectation] = &[
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::MachoAnalysis,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureRebuild,
        status: CapabilityStatus::Unsupported,
        reason_codes: REASON_FIXTURE_REBUILD_MACOS_ONLY,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureDriftCheck,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::Benchmark,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchCompile,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchRuntime,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
];
const EXPECT_MACOS_ARM64_FULL: &[CompatibilityCapabilityExpectation] = &[
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::MachoAnalysis,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureRebuild,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureDriftCheck,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::Benchmark,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_THROUGHPUT_SMOKE_LINUX_ARM64_ONLY,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchCompile,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchRuntime,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_THROUGHPUT_SMOKE_LINUX_ARM64_ONLY,
    },
];
const EXPECT_LINUX_X86_64_COMPILE_ONLY: &[CompatibilityCapabilityExpectation] = &[
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::MachoAnalysis,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureRebuild,
        status: CapabilityStatus::Unsupported,
        reason_codes: REASON_FIXTURE_REBUILD_MACOS_ONLY,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureDriftCheck,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::Benchmark,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_THROUGHPUT_SMOKE_LINUX_ARM64_ONLY,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchCompile,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchRuntime,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_THROUGHPUT_SMOKE_LINUX_ARM64_ONLY,
    },
];
const EXPECT_WINDOWS_X86_64_DEGRADED: &[CompatibilityCapabilityExpectation] = &[
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::MachoAnalysis,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_HOST_NOT_CI_VERIFIED,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureRebuild,
        status: CapabilityStatus::Unsupported,
        reason_codes: REASON_FIXTURE_REBUILD_MACOS_ONLY,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureDriftCheck,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::Benchmark,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: &[
            "host_not_ci_verified_for_bench_compile",
            "throughput_smoke_linux_arm64_only",
        ],
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchCompile,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_HOST_NOT_CI_VERIFIED_FOR_BENCH_COMPILE,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchRuntime,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_THROUGHPUT_SMOKE_LINUX_ARM64_ONLY,
    },
];
const EXPECT_LINUX_ARM64_NO_HASH_BACKEND: &[CompatibilityCapabilityExpectation] = &[
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::MachoAnalysis,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureRebuild,
        status: CapabilityStatus::Unsupported,
        reason_codes: REASON_FIXTURE_REBUILD_MACOS_ONLY,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureDriftCheck,
        status: CapabilityStatus::Unsupported,
        reason_codes: REASON_MISSING_USABLE_HASH_TOOL,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::Benchmark,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchCompile,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchRuntime,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
];
const EXPECT_MACOS_ARM64_MISSING_SDK_PROBE: &[CompatibilityCapabilityExpectation] = &[
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::MachoAnalysis,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureRebuild,
        status: CapabilityStatus::Unsupported,
        reason_codes: REASON_XCRUN_SDK_PATH_PROBE_FAILED,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureDriftCheck,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::Benchmark,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_THROUGHPUT_SMOKE_LINUX_ARM64_ONLY,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchCompile,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchRuntime,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_THROUGHPUT_SMOKE_LINUX_ARM64_ONLY,
    },
];
const EXPECT_UNKNOWN_SOLARIS_SPARC64_OPENSSL: &[CompatibilityCapabilityExpectation] = &[
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::MachoAnalysis,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_HOST_NOT_CI_VERIFIED,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureRebuild,
        status: CapabilityStatus::Unsupported,
        reason_codes: REASON_FIXTURE_REBUILD_MACOS_ONLY,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::FixtureDriftCheck,
        status: CapabilityStatus::Supported,
        reason_codes: NO_REASON_CODES,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::Benchmark,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: &[
            "host_not_ci_verified_for_bench_compile",
            "throughput_smoke_linux_arm64_only",
        ],
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchCompile,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_HOST_NOT_CI_VERIFIED_FOR_BENCH_COMPILE,
    },
    CompatibilityCapabilityExpectation {
        capability: CompatibilityCapability::BenchRuntime,
        status: CapabilityStatus::SupportedWithDegradedFeatures,
        reason_codes: REASON_THROUGHPUT_SMOKE_LINUX_ARM64_ONLY,
    },
];

const ISSUE_FIXTURE_ONLY: &[&str] = &["fixture_rebuild_macos_only"];
const ISSUE_THROUGHPUT_ONLY: &[&str] = &["throughput_smoke_linux_arm64_only"];
const ISSUE_FIXTURE_AND_THROUGHPUT: &[&str] = &[
    "fixture_rebuild_macos_only",
    "throughput_smoke_linux_arm64_only",
];
const ISSUE_WINDOWS_DEGRADED: &[&str] = &[
    "host_not_ci_verified",
    "fixture_rebuild_macos_only",
    "host_not_ci_verified_for_bench_compile",
    "throughput_smoke_linux_arm64_only",
];
const ISSUE_FIXTURE_AND_HASH: &[&str] = &["fixture_rebuild_macos_only", "missing_usable_hash_tool"];
const ISSUE_SDK_AND_THROUGHPUT: &[&str] = &[
    "xcrun_sdk_path_probe_failed",
    "throughput_smoke_linux_arm64_only",
];
const ISSUE_UNKNOWN_HOST: &[&str] = &[
    "host_not_ci_verified",
    "fixture_rebuild_macos_only",
    "host_not_ci_verified_for_bench_compile",
    "throughput_smoke_linux_arm64_only",
];

const COMPATIBILITY_VERIFICATION_CORPUS: [CompatibilityVerificationScenario; 7] = [
    CompatibilityVerificationScenario {
        id: "linux-arm64-full",
        host_platform: "linux",
        host_architecture: "arm64",
        expected_host_class: CompatibilityHostClass::PrimarySupported,
        tools_usable: TOOLS_ALL_USABLE,
        expected_capabilities: EXPECT_LINUX_ARM64_FULL,
        expected_overall_status: CapabilityStatus::Unsupported,
        expected_issue_codes: ISSUE_FIXTURE_ONLY,
    },
    CompatibilityVerificationScenario {
        id: "macos-arm64-full",
        host_platform: "macos",
        host_architecture: "arm64",
        expected_host_class: CompatibilityHostClass::PrimarySupported,
        tools_usable: TOOLS_ALL_USABLE,
        expected_capabilities: EXPECT_MACOS_ARM64_FULL,
        expected_overall_status: CapabilityStatus::SupportedWithDegradedFeatures,
        expected_issue_codes: ISSUE_THROUGHPUT_ONLY,
    },
    CompatibilityVerificationScenario {
        id: "linux-x86_64-compile-only",
        host_platform: "linux",
        host_architecture: "x86_64",
        expected_host_class: CompatibilityHostClass::PrimarySupported,
        tools_usable: TOOLS_ALL_USABLE,
        expected_capabilities: EXPECT_LINUX_X86_64_COMPILE_ONLY,
        expected_overall_status: CapabilityStatus::Unsupported,
        expected_issue_codes: ISSUE_FIXTURE_AND_THROUGHPUT,
    },
    CompatibilityVerificationScenario {
        id: "windows-x86_64-degraded",
        host_platform: "windows",
        host_architecture: "x86_64",
        expected_host_class: CompatibilityHostClass::OutsidePrimaryMatrix,
        tools_usable: TOOLS_OPENSSL_ONLY,
        expected_capabilities: EXPECT_WINDOWS_X86_64_DEGRADED,
        expected_overall_status: CapabilityStatus::Unsupported,
        expected_issue_codes: ISSUE_WINDOWS_DEGRADED,
    },
    CompatibilityVerificationScenario {
        id: "linux-arm64-no-hash-backend",
        host_platform: "linux",
        host_architecture: "arm64",
        expected_host_class: CompatibilityHostClass::PrimarySupported,
        tools_usable: TOOLS_NO_HASH_BACKEND,
        expected_capabilities: EXPECT_LINUX_ARM64_NO_HASH_BACKEND,
        expected_overall_status: CapabilityStatus::Unsupported,
        expected_issue_codes: ISSUE_FIXTURE_AND_HASH,
    },
    CompatibilityVerificationScenario {
        id: "macos-arm64-missing-sdk-probe",
        host_platform: "macos",
        host_architecture: "arm64",
        expected_host_class: CompatibilityHostClass::PrimarySupported,
        tools_usable: TOOLS_MISSING_SDK_PROBE,
        expected_capabilities: EXPECT_MACOS_ARM64_MISSING_SDK_PROBE,
        expected_overall_status: CapabilityStatus::Unsupported,
        expected_issue_codes: ISSUE_SDK_AND_THROUGHPUT,
    },
    CompatibilityVerificationScenario {
        id: "unknown-solaris-sparc64-openssl",
        host_platform: "solaris",
        host_architecture: "sparc64",
        expected_host_class: CompatibilityHostClass::OutsidePrimaryMatrix,
        tools_usable: TOOLS_OPENSSL_ONLY,
        expected_capabilities: EXPECT_UNKNOWN_SOLARIS_SPARC64_OPENSSL,
        expected_overall_status: CapabilityStatus::Unsupported,
        expected_issue_codes: ISSUE_UNKNOWN_HOST,
    },
];

impl CompatibilityCapability {
    pub const ALL: [Self; 6] = [
        Self::MachoAnalysis,
        Self::FixtureRebuild,
        Self::FixtureDriftCheck,
        Self::Benchmark,
        Self::BenchCompile,
        Self::BenchRuntime,
    ];
    pub const DOCTOR_CHECK_ALL: [Self; 5] = [
        Self::MachoAnalysis,
        Self::FixtureRebuild,
        Self::FixtureDriftCheck,
        Self::BenchCompile,
        Self::BenchRuntime,
    ];
    pub const DOCTOR_CHECK_PORTABLE: [Self; 3] = [
        Self::MachoAnalysis,
        Self::FixtureDriftCheck,
        Self::BenchCompile,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::MachoAnalysis => "macho_analysis",
            Self::FixtureRebuild => "fixture_rebuild",
            Self::FixtureDriftCheck => "fixture_drift_check",
            Self::Benchmark => "benchmark",
            Self::BenchCompile => "bench_compile",
            Self::BenchRuntime => "bench_runtime",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            Self::MachoAnalysis => "macho-analysis",
            Self::FixtureRebuild => "fixture-rebuild",
            Self::FixtureDriftCheck => "fixture-drift-check",
            Self::Benchmark => "benchmark",
            Self::BenchCompile => "bench-compile",
            Self::BenchRuntime => "bench-runtime",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match normalize_identifier(value).as_str() {
            "machoanalysis" => Some(Self::MachoAnalysis),
            "fixturerebuild" => Some(Self::FixtureRebuild),
            "fixturedriftcheck" => Some(Self::FixtureDriftCheck),
            "benchmark" => Some(Self::Benchmark),
            "benchcompile" => Some(Self::BenchCompile),
            "benchruntime" => Some(Self::BenchRuntime),
            _ => None,
        }
    }

    pub fn role(self) -> CompatibilityCapabilityRole {
        match self {
            Self::Benchmark => CompatibilityCapabilityRole::DerivedSummary,
            Self::MachoAnalysis
            | Self::FixtureRebuild
            | Self::FixtureDriftCheck
            | Self::BenchCompile
            | Self::BenchRuntime => CompatibilityCapabilityRole::PrimaryInput,
        }
    }

    pub fn is_primary_input(self) -> bool {
        matches!(self.role(), CompatibilityCapabilityRole::PrimaryInput)
    }

    pub fn is_derived_summary(self) -> bool {
        matches!(self.role(), CompatibilityCapabilityRole::DerivedSummary)
    }

    pub fn summary_inputs(self) -> &'static [Self] {
        match self {
            Self::Benchmark => BENCHMARK_SUMMARY_INPUTS,
            Self::MachoAnalysis
            | Self::FixtureRebuild
            | Self::FixtureDriftCheck
            | Self::BenchCompile
            | Self::BenchRuntime => NO_SUMMARY_INPUTS,
        }
    }
}

impl fmt::Display for CompatibilityCapability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompatibilityPolicy;

impl CompatibilityPolicy {
    pub const PRIMARY_SUPPORTED_HOSTS: [(HostPlatform, HostArchitecture); 3] = [
        (HostPlatform::MacOS, HostArchitecture::Arm64),
        (HostPlatform::Linux, HostArchitecture::X86_64),
        (HostPlatform::Linux, HostArchitecture::Arm64),
    ];
    pub const DOCTOR_CHECK_ALL: [CompatibilityCapability; 5] =
        CompatibilityCapability::DOCTOR_CHECK_ALL;
    pub const DOCTOR_CHECK_PORTABLE: [CompatibilityCapability; 3] =
        CompatibilityCapability::DOCTOR_CHECK_PORTABLE;

    pub fn policies() -> &'static [CompatibilityCapabilityPolicy] {
        &COMPATIBILITY_CAPABILITY_POLICIES
    }

    pub fn capability(
        capability: CompatibilityCapability,
    ) -> &'static CompatibilityCapabilityPolicy {
        COMPATIBILITY_CAPABILITY_POLICIES
            .iter()
            .find(|policy| policy.capability == capability)
            .expect("compatibility capability policy missing")
    }

    pub fn is_primary_supported_host(
        platform: &HostPlatform,
        architecture: &HostArchitecture,
    ) -> bool {
        matches!(
            (platform, architecture),
            (HostPlatform::MacOS, _)
                | (HostPlatform::Linux, HostArchitecture::X86_64)
                | (HostPlatform::Linux, HostArchitecture::Arm64)
        )
    }

    pub fn host_class(
        platform: &HostPlatform,
        architecture: &HostArchitecture,
    ) -> CompatibilityHostClass {
        if Self::is_primary_supported_host(platform, architecture) {
            CompatibilityHostClass::PrimarySupported
        } else {
            CompatibilityHostClass::OutsidePrimaryMatrix
        }
    }

    pub fn expected_status_for_host_rule(
        rule: CompatibilityHostRule,
        platform: &HostPlatform,
        architecture: &HostArchitecture,
    ) -> CapabilityStatus {
        match rule {
            CompatibilityHostRule::PrimarySupportedHosts => {
                if Self::is_primary_supported_host(platform, architecture) {
                    CapabilityStatus::Supported
                } else {
                    CapabilityStatus::SupportedWithDegradedFeatures
                }
            }
            CompatibilityHostRule::MacOSOnly => {
                if *platform == HostPlatform::MacOS {
                    CapabilityStatus::Supported
                } else {
                    CapabilityStatus::Unsupported
                }
            }
            CompatibilityHostRule::LinuxArm64Only => {
                if *platform == HostPlatform::Linux && *architecture == HostArchitecture::Arm64 {
                    CapabilityStatus::Supported
                } else {
                    CapabilityStatus::SupportedWithDegradedFeatures
                }
            }
            CompatibilityHostRule::AnyHost | CompatibilityHostRule::DerivedFromInputs => {
                CapabilityStatus::Supported
            }
        }
    }

    pub fn verification_corpus() -> &'static [CompatibilityVerificationScenario] {
        &COMPATIBILITY_VERIFICATION_CORPUS
    }

    pub fn verification_scenario(id: &str) -> Option<&'static CompatibilityVerificationScenario> {
        COMPATIBILITY_VERIFICATION_CORPUS
            .iter()
            .find(|scenario| scenario.id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CompatibilityIssue {
    pub code: String,
    pub message: String,
}

impl CompatibilityIssue {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for CompatibilityIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endianness {
    Little,
    Big,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Platform {
    MacOS,
    IOS,
    TVOS,
    WatchOS,
    MacCatalyst,
    DriverKit,
    VisionOS,
    VisionOSSimulator,
    Unknown(String),
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MacOS => f.write_str("macos"),
            Self::IOS => f.write_str("ios"),
            Self::TVOS => f.write_str("tvos"),
            Self::WatchOS => f.write_str("watchos"),
            Self::MacCatalyst => f.write_str("maccatalyst"),
            Self::DriverKit => f.write_str("driverkit"),
            Self::VisionOS => f.write_str("visionos"),
            Self::VisionOSSimulator => f.write_str("visionos-simulator"),
            Self::Unknown(value) => f.write_str(value),
        }
    }
}

impl Platform {
    pub fn unknown(raw: impl Into<String>) -> Self {
        Self::Unknown(raw.into())
    }

    pub fn parse(value: &str) -> Self {
        match normalize_identifier(value).as_str() {
            "macos" => Self::MacOS,
            "ios" => Self::IOS,
            "tvos" => Self::TVOS,
            "watchos" => Self::WatchOS,
            "maccatalyst" => Self::MacCatalyst,
            "driverkit" => Self::DriverKit,
            "visionos" => Self::VisionOS,
            "visionossimulator" => Self::VisionOSSimulator,
            _ => Self::Unknown(value.to_string()),
        }
    }

    pub fn raw_identifier(&self) -> Option<&str> {
        match self {
            Self::Unknown(raw) => Some(raw.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceInfo {
    pub offset: u64,
    pub size: u64,
    pub is_universal: bool,
    pub cpu_subtype: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceDescriptor {
    pub offset: u64,
    pub size: u64,
    pub is_universal: bool,
    pub cpu_subtype: u32,
    pub architecture: Architecture,
    pub selected: bool,
}

impl SliceDescriptor {
    pub fn from_selected_slice(slice: &SliceInfo, architecture: Architecture) -> Self {
        Self {
            offset: slice.offset,
            size: slice.size,
            is_universal: slice.is_universal,
            cpu_subtype: slice.cpu_subtype,
            architecture,
            selected: true,
        }
    }

    pub fn file_range(&self) -> Option<Range<u64>> {
        self.offset
            .checked_add(self.size)
            .map(|end| self.offset..end)
    }

    pub fn contains_file_offset(&self, file_offset: u64) -> bool {
        self.file_range()
            .map(|range| range.contains(&file_offset))
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub file_offset: u64,
    pub file_size: u64,
    pub readable: bool,
    pub writable: bool,
    pub executable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub segment_name: String,
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub file_offset: Option<u64>,
    pub file_size: u64,
    pub kind: String,
    pub executable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionKind {
    Text,
    Data,
    ReadOnlyData,
    ReadOnlyString,
    UninitializedData,
    Tls,
    Metadata,
    Other(String),
}

impl SectionKind {
    pub fn parse(value: &str) -> Self {
        match normalize_identifier(value).as_str() {
            "text" => Self::Text,
            "data" => Self::Data,
            "readonlydata" => Self::ReadOnlyData,
            "readonlystring" => Self::ReadOnlyString,
            "uninitializeddata" => Self::UninitializedData,
            "tls" | "threadlocaldata" => Self::Tls,
            "metadata" => Self::Metadata,
            _ => Self::Other(value.to_string()),
        }
    }
}

impl fmt::Display for SectionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text => f.write_str("text"),
            Self::Data => f.write_str("data"),
            Self::ReadOnlyData => f.write_str("readonly-data"),
            Self::ReadOnlyString => f.write_str("readonly-string"),
            Self::UninitializedData => f.write_str("uninitialized-data"),
            Self::Tls => f.write_str("tls"),
            Self::Metadata => f.write_str("metadata"),
            Self::Other(value) => f.write_str(value),
        }
    }
}

impl Section {
    pub fn full_name(&self) -> String {
        format!("{}:{}", self.segment_name, self.name)
    }

    pub fn kind_typed(&self) -> SectionKind {
        SectionKind::parse(&self.kind)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymbolKind {
    Text,
    Data,
    Section,
    File,
    Label,
    Unknown(String),
}

impl fmt::Display for SymbolKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text => f.write_str("text"),
            Self::Data => f.write_str("data"),
            Self::Section => f.write_str("section"),
            Self::File => f.write_str("file"),
            Self::Label => f.write_str("label"),
            Self::Unknown(value) => f.write_str(value),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub kind: SymbolKind,
    pub defined: bool,
    pub global: bool,
    pub weak: bool,
    pub section: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub name: String,
    pub dylib: String,
    pub address: Option<u64>,
    pub offset: Option<u64>,
    pub addend: i64,
    pub is_lazy: bool,
    pub is_weak: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relocation {
    pub section: String,
    pub address: u64,
    pub size: u8,
    pub kind: String,
    pub encoding: String,
    pub target: String,
    pub addend: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RelocationKindId(String);

impl RelocationKindId {
    pub fn parse(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RelocationKindId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RelocationEncodingId(String);

impl RelocationEncodingId {
    pub fn parse(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RelocationEncodingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelocationTargetKind {
    Absolute,
    Symbol(String),
    Section(String),
    Other(String),
}

impl RelocationTargetKind {
    pub fn parse(value: &str) -> Self {
        if value.eq_ignore_ascii_case("absolute") {
            return Self::Absolute;
        }
        if let Some(symbol) = value.strip_prefix("symbol#") {
            return Self::Symbol(symbol.to_string());
        }
        if let Some(section) = value.strip_prefix("section#") {
            return Self::Section(section.to_string());
        }
        Self::Other(value.to_string())
    }
}

impl Relocation {
    pub fn kind_typed(&self) -> RelocationKindId {
        RelocationKindId::parse(self.kind.clone())
    }

    pub fn encoding_typed(&self) -> RelocationEncodingId {
        RelocationEncodingId::parse(self.encoding.clone())
    }

    pub fn target_typed(&self) -> RelocationTargetKind {
        RelocationTargetKind::parse(&self.target)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportKind {
    Regular,
    Reexport {
        dylib: String,
        symbol: Option<String>,
    },
    Resolver {
        resolver_address: Option<u64>,
    },
    StubAndResolver {
        stub_address: Option<u64>,
        resolver_address: Option<u64>,
    },
    WeakDefinition,
    Absolute,
    ThreadLocal,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRecord {
    pub name: String,
    pub address: Option<u64>,
    pub raw_flags: String,
    pub flags: ExportFlags,
    pub kind: ExportKind,
    pub reexport_target: Option<(String, Option<String>)>,
    pub resolver_target: Option<u64>,
}

pub type ExportedSymbol = ExportRecord;

const EXPORT_FLAG_KIND_MASK: u64 = 0x03;
const EXPORT_FLAG_KIND_REGULAR: u8 = 0x00;
const EXPORT_FLAG_KIND_THREAD_LOCAL: u8 = 0x01;
const EXPORT_FLAG_KIND_ABSOLUTE: u8 = 0x02;
const EXPORT_FLAG_WEAK_DEFINITION: u64 = 0x04;
const EXPORT_FLAG_REEXPORT: u64 = 0x08;
const EXPORT_FLAG_STUB_AND_RESOLVER: u64 = 0x10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExportFlags {
    pub raw_bits: u64,
    pub kind_bits: u8,
    pub is_weak_definition: bool,
    pub is_reexport: bool,
    pub is_stub_and_resolver: bool,
    pub is_thread_local: bool,
    pub is_absolute: bool,
    pub unknown_bits: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportFlagName {
    WeakDefinition,
    Reexport,
    StubAndResolver,
    ThreadLocal,
    Absolute,
}

impl ExportFlags {
    pub const fn from_bits(raw_bits: u64) -> Self {
        let kind_bits = (raw_bits & EXPORT_FLAG_KIND_MASK) as u8;
        let known_bits = EXPORT_FLAG_KIND_MASK
            | EXPORT_FLAG_WEAK_DEFINITION
            | EXPORT_FLAG_REEXPORT
            | EXPORT_FLAG_STUB_AND_RESOLVER;
        Self {
            raw_bits,
            kind_bits,
            is_weak_definition: raw_bits & EXPORT_FLAG_WEAK_DEFINITION != 0,
            is_reexport: raw_bits & EXPORT_FLAG_REEXPORT != 0,
            is_stub_and_resolver: raw_bits & EXPORT_FLAG_STUB_AND_RESOLVER != 0,
            is_thread_local: kind_bits == EXPORT_FLAG_KIND_THREAD_LOCAL,
            is_absolute: kind_bits == EXPORT_FLAG_KIND_ABSOLUTE,
            unknown_bits: raw_bits & !known_bits,
        }
    }

    // Compatibility helper for older tests/callers that constructed flags from descriptive text.
    pub fn parse(value: impl AsRef<str>) -> Self {
        let value = value.as_ref().to_ascii_lowercase();
        let mut raw_bits = 0u64;
        if value.contains("weak") {
            raw_bits |= EXPORT_FLAG_WEAK_DEFINITION;
        }
        if value.contains("reexport") {
            raw_bits |= EXPORT_FLAG_REEXPORT;
        }
        if value.contains("stub-and-resolver")
            || value.contains("stub_and_resolver")
            || value.contains("stub and resolver")
            || (value.contains("stub") && value.contains("resolver"))
        {
            raw_bits |= EXPORT_FLAG_STUB_AND_RESOLVER;
        }
        if value.contains("thread-local")
            || value.contains("thread_local")
            || value.contains("threadlocal")
        {
            raw_bits |= u64::from(EXPORT_FLAG_KIND_THREAD_LOCAL);
        } else if value.contains("absolute") {
            raw_bits |= u64::from(EXPORT_FLAG_KIND_ABSOLUTE);
        } else {
            raw_bits |= u64::from(EXPORT_FLAG_KIND_REGULAR);
        }
        Self::from_bits(raw_bits)
    }

    pub const fn kind_name(&self) -> &'static str {
        match self.kind_bits {
            EXPORT_FLAG_KIND_REGULAR => "regular",
            EXPORT_FLAG_KIND_THREAD_LOCAL => "thread_local",
            EXPORT_FLAG_KIND_ABSOLUTE => "absolute",
            _ => "unknown",
        }
    }

    pub fn flag_names(&self) -> impl Iterator<Item = ExportFlagName> {
        let mut flags = [None; 5];
        let mut index = 0usize;
        if self.is_weak_definition {
            flags[index] = Some(ExportFlagName::WeakDefinition);
            index += 1;
        }
        if self.is_reexport {
            flags[index] = Some(ExportFlagName::Reexport);
            index += 1;
        }
        if self.is_stub_and_resolver {
            flags[index] = Some(ExportFlagName::StubAndResolver);
            index += 1;
        }
        if self.is_thread_local {
            flags[index] = Some(ExportFlagName::ThreadLocal);
            index += 1;
        }
        if self.is_absolute {
            flags[index] = Some(ExportFlagName::Absolute);
        }
        flags.into_iter().flatten()
    }
}

impl fmt::Display for ExportFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "raw_bits={:#x} kind_bits={:#x} kind={} weak={} reexport={} stub_and_resolver={} thread_local={} absolute={} unknown_bits={:#x}",
            self.raw_bits,
            self.kind_bits,
            self.kind_name(),
            self.is_weak_definition,
            self.is_reexport,
            self.is_stub_and_resolver,
            self.is_thread_local,
            self.is_absolute,
            self.unknown_bits
        )
    }
}

impl ExportRecord {
    pub fn flags_typed(&self) -> ExportFlags {
        self.flags.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ObjcMetadata {
    pub class_names: Vec<String>,
    pub selector_names: Vec<String>,
    pub method_names: Vec<String>,
    pub image_info_flags: Option<u32>,
    pub pointer_refs: Vec<ObjcPointerRef>,
    pub classes: Vec<ObjcClassRecord>,
    pub protocols: Vec<ObjcProtocolRecord>,
    pub categories: Vec<ObjcCategoryRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjcPointerKind {
    SelRef,
    ClassRef,
    ClassList,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjcPointerRef {
    pub kind: ObjcPointerKind,
    pub table_address: u64,
    pub raw_pointer: u64,
    pub resolved_address: Option<u64>,
    pub resolved_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjcClassRecord {
    pub class_pointer: u64,
    pub name: Option<String>,
    pub name_source: ObjcNameSource,
    pub superclass_pointer: Option<u64>,
    pub superclass_name: Option<String>,
    pub metaclass_pointer: Option<u64>,
    pub ro_pointer: Option<u64>,
    pub method_list_pointer: Option<u64>,
    pub property_list_pointer: Option<u64>,
    pub protocol_list_pointer: Option<u64>,
    pub ivar_list_pointer: Option<u64>,
    pub methods: Vec<ObjcMethodRecord>,
    pub class_methods: Vec<ObjcMethodRecord>,
    pub properties: Vec<ObjcPropertyRecord>,
    pub ivars: Vec<ObjcIvarRecord>,
    pub adopted_protocols: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjcProtocolRecord {
    pub pointer: u64,
    pub name: Option<String>,
    pub name_source: ObjcNameSource,
    pub required_instance_methods: Vec<ObjcMethodRecord>,
    pub required_class_methods: Vec<ObjcMethodRecord>,
    pub optional_instance_methods: Vec<ObjcMethodRecord>,
    pub optional_class_methods: Vec<ObjcMethodRecord>,
    pub properties: Vec<ObjcPropertyRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjcCategoryRecord {
    pub pointer: u64,
    pub name: Option<String>,
    pub name_source: ObjcNameSource,
    pub record_source: ObjcCategoryRecordSource,
    pub class_pointer: Option<u64>,
    pub class_name: Option<String>,
    pub class_name_source: ObjcNameSource,
    pub property_list_pointer: Option<u64>,
    pub protocol_list_pointer: Option<u64>,
    pub properties_source: ObjcNameSource,
    pub protocols_source: ObjcNameSource,
    pub methods: Vec<ObjcMethodRecord>,
    pub class_methods: Vec<ObjcMethodRecord>,
    pub properties: Vec<ObjcPropertyRecord>,
    pub adopted_protocols: Vec<String>,
}

impl ObjcCategoryRecord {
    pub fn has_list_backing(&self) -> bool {
        self.property_list_pointer.is_some() || self.protocol_list_pointer.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjcCategoryRecordSource {
    RuntimeList,
    SymbolSynthesis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjcMethodOwnerKind {
    Class,
    Metaclass,
    Protocol,
    Category,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjcMethodRecord {
    pub owner_pointer: u64,
    pub owner_kind: ObjcMethodOwnerKind,
    pub is_class_method: bool,
    pub selector: Option<String>,
    pub selector_source: ObjcSelectorSource,
    pub implementation: Option<u64>,
    pub type_encoding: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjcNameSource {
    Runtime,
    PointerTable,
    LegacyPool,
    Unresolved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjcSelectorSource {
    Direct,
    Relative,
    LegacyPool,
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjcPropertyRecord {
    pub owner_pointer: u64,
    pub name: Option<String>,
    pub name_source: ObjcNameSource,
    pub attributes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjcIvarRecord {
    pub owner_pointer: u64,
    pub name: Option<String>,
    pub name_source: ObjcNameSource,
    pub type_encoding: Option<String>,
    pub offset: Option<u64>,
}

impl ObjcMetadata {
    pub fn pointer_refs_of_kind(
        &self,
        kind: ObjcPointerKind,
    ) -> impl Iterator<Item = &ObjcPointerRef> {
        self.pointer_refs
            .iter()
            .filter(move |pointer_ref| pointer_ref.kind == kind)
    }

    pub fn class_by_name(&self, name: &str) -> Option<&ObjcClassRecord> {
        self.classes
            .iter()
            .find(|class_record| class_record.name.as_deref() == Some(name))
    }

    pub fn protocol_by_name(&self, name: &str) -> Option<&ObjcProtocolRecord> {
        self.protocols
            .iter()
            .find(|protocol_record| protocol_record.name.as_deref() == Some(name))
    }

    pub fn class_by_pointer(&self, pointer: u64) -> Option<&ObjcClassRecord> {
        self.classes
            .iter()
            .find(|class_record| class_record.class_pointer == pointer)
    }

    pub fn protocol_by_pointer(&self, pointer: u64) -> Option<&ObjcProtocolRecord> {
        self.protocols
            .iter()
            .find(|protocol_record| protocol_record.pointer == pointer)
    }

    pub fn category_by_name(&self, name: &str) -> Option<&ObjcCategoryRecord> {
        self.categories
            .iter()
            .find(|category_record| category_record.name.as_deref() == Some(name))
    }

    pub fn category_by_pointer(&self, pointer: u64) -> Option<&ObjcCategoryRecord> {
        self.categories
            .iter()
            .find(|category_record| category_record.pointer == pointer)
    }

    pub fn category_by_class_and_name(
        &self,
        class_name: &str,
        category_name: &str,
    ) -> Option<&ObjcCategoryRecord> {
        self.categories.iter().find(|category_record| {
            category_record.class_name.as_deref() == Some(class_name)
                && category_record.name.as_deref() == Some(category_name)
        })
    }

    pub fn categories_for_class<'a>(
        &'a self,
        class_name: &'a str,
    ) -> impl Iterator<Item = &'a ObjcCategoryRecord> {
        self.categories.iter().filter(move |category_record| {
            category_record.class_name.as_deref() == Some(class_name)
        })
    }

    pub fn synthetic_categories(&self) -> impl Iterator<Item = &ObjcCategoryRecord> {
        self.categories.iter().filter(|category_record| {
            category_record.record_source == ObjcCategoryRecordSource::SymbolSynthesis
        })
    }

    pub fn methods_with_selector_source(
        &self,
        source: ObjcSelectorSource,
    ) -> impl Iterator<Item = &ObjcMethodRecord> {
        self.classes
            .iter()
            .flat_map(|record| record.methods.iter().chain(record.class_methods.iter()))
            .chain(self.protocols.iter().flat_map(|record| {
                record
                    .required_instance_methods
                    .iter()
                    .chain(record.required_class_methods.iter())
                    .chain(record.optional_instance_methods.iter())
                    .chain(record.optional_class_methods.iter())
            }))
            .chain(
                self.categories
                    .iter()
                    .flat_map(|record| record.methods.iter().chain(record.class_methods.iter())),
            )
            .filter(move |record| record.selector_source == source)
    }
}

/// An optional table of the file that the loader did not use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoadTable {
    Bind,
    LazyBind,
    /// The imports read from the symbol table: the dysymtab undefined
    /// range, the symbol names and the library ordinals.
    Imports,
    ExportTrie,
    ChainedFixups,
    IndirectSymbols,
    StubHelpers,
}

impl LoadTable {
    /// The name used in text and JSON output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bind => "bind",
            Self::LazyBind => "lazy_bind",
            Self::Imports => "imports",
            Self::ExportTrie => "export_trie",
            Self::ChainedFixups => "chained_fixups",
            Self::IndirectSymbols => "indirect_symbols",
            Self::StubHelpers => "stub_helpers",
        }
    }
}

impl fmt::Display for LoadTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A table the loader skipped because it is malformed, and why. The image
/// holds what could be read without it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadDiagnostic {
    pub table: LoadTable,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DyldMetadata {
    pub imported_dylibs: Vec<String>,
    pub rpaths: Vec<String>,
    pub exported_symbols: Vec<ExportedSymbol>,
    pub function_starts: Vec<u64>,
    pub has_rebases: bool,
    pub has_binds: bool,
    pub has_chained_fixups: bool,
    pub import_bindings: Vec<ImportBindingRecord>,
    pub stubs: Vec<StubEntry>,
    pub stub_helpers: Vec<StubHelperEntry>,
}

impl DyldMetadata {
    pub fn export_by_name(&self, name: &str) -> Option<&ExportRecord> {
        self.exported_symbols
            .iter()
            .find(|export_record| export_record.name == name)
    }

    pub fn export_by_address(&self, address: u64) -> Option<&ExportRecord> {
        self.exported_symbols
            .iter()
            .find(|export_record| export_record.address == Some(address))
    }

    pub fn exports_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a ExportRecord> {
        self.exported_symbols
            .iter()
            .filter(move |export_record| export_record.name == name)
    }

    pub fn binding_for_symbol(&self, dylib: &str, name: &str) -> Option<&ImportBindingRecord> {
        self.import_bindings
            .iter()
            .find(|binding| binding.dylib == dylib && binding.name == name)
    }

    pub fn binding_for_ordinal(&self, ordinal: u32) -> Option<&ImportBindingRecord> {
        self.import_bindings
            .iter()
            .find(|binding| binding.ordinal == Some(ordinal))
    }

    pub fn binding_for_symbol_index(&self, symbol_index: u32) -> Option<&ImportBindingRecord> {
        self.import_bindings
            .iter()
            .find(|binding| binding.symbol_index == Some(symbol_index))
    }

    pub fn bindings_at_address(&self, address: u64) -> impl Iterator<Item = &ImportBindingRecord> {
        self.import_bindings
            .iter()
            .filter(move |binding| binding.address == Some(address))
    }

    pub fn stub_for_address(&self, address: u64) -> Option<&StubEntry> {
        self.stubs
            .iter()
            .find(|stub_entry| stub_entry.stub_address == address)
    }

    pub fn stub_for_pointer_address(&self, address: u64) -> Option<&StubEntry> {
        self.stubs
            .iter()
            .find(|stub_entry| stub_entry.pointer_address == Some(address))
    }

    pub fn stub_for_helper_address(&self, address: u64) -> Option<&StubEntry> {
        self.stubs
            .iter()
            .find(|stub_entry| stub_entry.helper_address == Some(address))
    }

    pub fn helper_for_address(&self, address: u64) -> Option<&StubHelperEntry> {
        self.stub_helpers
            .iter()
            .find(|helper_entry| helper_entry.helper_address == address)
    }

    pub fn helper_for_stub_address(&self, address: u64) -> Option<&StubHelperEntry> {
        self.stub_helpers
            .iter()
            .find(|helper_entry| helper_entry.target_stub == Some(address))
    }

    pub fn helper_for_pointer_address(&self, address: u64) -> Option<&StubHelperEntry> {
        self.stub_helpers
            .iter()
            .find(|helper_entry| helper_entry.pointer_address == Some(address))
    }

    pub fn helper_for_binding_ordinal(&self, ordinal: u32) -> Option<&StubHelperEntry> {
        self.stub_helpers
            .iter()
            .find(|helper_entry| helper_entry.binding_ordinal == Some(ordinal))
    }

    pub fn helpers_for_symbol<'a>(
        &'a self,
        dylib: &'a str,
        name: &'a str,
    ) -> impl Iterator<Item = &'a StubHelperEntry> {
        self.stub_helpers.iter().filter(move |helper_entry| {
            helper_entry.dylib.as_deref() == Some(dylib)
                && helper_entry.name.as_deref() == Some(name)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportBindingSource {
    ChainedFixup,
    IndirectSymbol,
    Stub,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportBindingKind {
    Lazy,
    NonLazy,
    ChainedFixup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportBindingRecord {
    pub dylib: String,
    pub name: String,
    pub address: Option<u64>,
    pub offset: Option<u64>,
    pub addend: i64,
    pub ordinal: Option<u32>,
    pub symbol_index: Option<u32>,
    pub binding_kind: ImportBindingKind,
    pub source: ImportBindingSource,
    pub is_weak: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StubKind {
    Lazy,
    NonLazy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubEntry {
    pub stub_address: u64,
    pub section: Option<String>,
    pub pointer_section: Option<String>,
    pub pointer_address: Option<u64>,
    pub helper_address: Option<u64>,
    pub binding_ordinal: Option<u32>,
    pub stub_kind: StubKind,
    pub dylib: Option<String>,
    pub name: Option<String>,
    pub source: ImportBindingSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubHelperEntry {
    pub helper_address: u64,
    pub target_stub: Option<u64>,
    pub stub_section: Option<String>,
    pub pointer_address: Option<u64>,
    pub pointer_section: Option<String>,
    pub binding_ordinal: Option<u32>,
    pub dylib: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operand {
    Register(String),
    ImmediateSigned(i64),
    ImmediateUnsigned(u64),
    FloatingImmediate(u32),
    Label(u64),
    Memory {
        base: String,
        index: Option<String>,
        index_modifier: Option<String>,
        displacement: i64,
        writeback: Option<String>,
    },
    ShiftedRegister {
        register: String,
        shift: String,
    },
    QualifiedRegister {
        register: String,
        qualifier: char,
    },
    MultiRegister(Vec<String>),
    SystemRegister(String),
    Condition(String),
    Name(String),
    Other(String),
}

impl fmt::Display for Operand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Register(reg) => f.write_str(reg),
            Self::ImmediateSigned(value) => write!(f, "#{value:#x}"),
            Self::ImmediateUnsigned(value) => write!(f, "#{value:#x}"),
            Self::FloatingImmediate(bits) => write!(f, "#{bits:#x}"),
            Self::Label(target) => write!(f, "{target:#x}"),
            Self::Memory {
                base,
                index,
                index_modifier,
                displacement,
                writeback,
            } => {
                write!(f, "[{base}")?;
                if let Some(index) = index {
                    write!(f, ", {index}")?;
                    if let Some(index_modifier) = index_modifier {
                        write!(f, ", {index_modifier}")?;
                    }
                }
                if *displacement != 0 {
                    write!(f, ", #{displacement:#x}")?;
                }
                write!(f, "]")?;
                if let Some(writeback) = writeback {
                    write!(f, "{writeback}")?;
                }
                Ok(())
            }
            Self::ShiftedRegister { register, shift } => write!(f, "{register}, {shift}"),
            Self::QualifiedRegister {
                register,
                qualifier,
            } => write!(f, "{register}.{qualifier}"),
            Self::MultiRegister(registers) => write!(f, "{{{}}}", registers.join(", ")),
            Self::SystemRegister(reg) => f.write_str(reg),
            Self::Condition(cond) => f.write_str(cond),
            Self::Name(value) => f.write_str(value),
            Self::Other(value) => f.write_str(value),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    Call {
        target: u64,
    },
    Branch {
        target: u64,
    },
    IndirectCall {
        via: String,
    },
    IndirectBranch {
        via: String,
    },
    Page {
        target: u64,
    },
    Data {
        target: u64,
    },
    Import {
        name: String,
        dylib: String,
        address: Option<u64>,
    },
    ImportBinding {
        dylib: String,
        name: String,
        address: Option<u64>,
        offset: Option<u64>,
        addend: i64,
        binding_kind: ImportBindingKind,
        source: ImportBindingSource,
        is_weak: bool,
    },
    Stub {
        stub_address: u64,
        section: Option<String>,
        pointer_section: Option<String>,
        pointer_address: Option<u64>,
        helper_address: Option<u64>,
        binding_ordinal: Option<u32>,
        stub_kind: StubKind,
        dylib: Option<String>,
        name: Option<String>,
        source: ImportBindingSource,
    },
    StubHelper {
        helper_address: u64,
        target_stub: Option<u64>,
        stub_section: Option<String>,
        pointer_address: Option<u64>,
        pointer_section: Option<String>,
        binding_ordinal: Option<u32>,
        dylib: Option<String>,
        name: Option<String>,
    },
    RelocationEvidence {
        address: u64,
        kind: String,
        encoding: String,
        target: String,
        addend: i64,
    },
}

/// The `kind` of an [`Annotation::Relocation`] on an instruction that
/// holds a relocation field the loader left as the file has it: the
/// operand there is a placeholder, not a value.
pub const UNAPPLIED_RELOCATION: &str = "unapplied";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Annotation {
    Symbol(String),
    TargetSymbol {
        address: u64,
        name: String,
    },
    Import {
        dylib: String,
        name: String,
    },
    IndirectControlFlow {
        kind: String,
        via: String,
    },
    Relocation {
        address: u64,
        kind: String,
        encoding: String,
        target: String,
        addend: i64,
    },
    ImportBinding {
        dylib: String,
        name: String,
        address: Option<u64>,
        offset: Option<u64>,
        addend: i64,
        binding_kind: ImportBindingKind,
        source: ImportBindingSource,
    },
    ImportBindingEvidence {
        dylib: String,
        name: String,
        address: Option<u64>,
        offset: Option<u64>,
        addend: i64,
        binding_kind: ImportBindingKind,
        source: ImportBindingSource,
    },
    RelocationEvidence {
        address: u64,
        kind: String,
        encoding: String,
        target: String,
        addend: i64,
    },
    JumpTableCandidate {
        base: u64,
        index_register: String,
        element_size: u8,
    },
    TableSlotResolved {
        table_base: u64,
        slot_address: u64,
        index_register: String,
        element_size: u8,
        encoding: TableSlotEncoding,
        target: u64,
    },
    IndirectTargetResolved {
        via: String,
        target: u64,
        reason: IndirectTargetReason,
    },
    Note(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TableSlotEncoding {
    Absolute32,
    Absolute64,
    Relative32,
}

impl fmt::Display for TableSlotEncoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Absolute32 => "absolute32",
            Self::Absolute64 => "absolute64",
            Self::Relative32 => "relative32",
        };
        f.write_str(text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndirectTargetReason {
    HelperTarget,
    StubTarget,
    ExportAddress,
    FunctionPointer,
    ImportPointer,
    RegisterState,
}

impl fmt::Display for IndirectTargetReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::HelperTarget => "helper-target",
            Self::StubTarget => "stub-target",
            Self::ExportAddress => "export-address",
            Self::FunctionPointer => "function-pointer",
            Self::ImportPointer => "import-pointer",
            Self::RegisterState => "register-state",
        };
        f.write_str(text)
    }
}

impl fmt::Display for Annotation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Symbol(name) => write!(f, "symbol {name}"),
            Self::TargetSymbol { address, name } => write!(f, "target {name} ({address:#x})"),
            Self::Import { dylib, name } => write!(f, "import {dylib}:{name}"),
            Self::IndirectControlFlow { kind, via } => {
                write!(f, "indirect {kind} via {via}")
            }
            Self::Relocation {
                address,
                kind,
                encoding,
                target,
                addend,
            } => write!(
                f,
                "reloc kind={kind} encoding={encoding} target={target} addend={addend} addr={address:#x}"
            ),
            Self::ImportBinding {
                dylib,
                name,
                address,
                offset,
                addend,
                binding_kind,
                source,
            } => write!(
                f,
                "binding {dylib}:{name} addr={} off={} addend={addend} kind={binding_kind:?} source={source:?}",
                address
                    .map(|value| format!("{value:#x}"))
                    .unwrap_or_else(|| "-".to_string()),
                offset
                    .map(|value| format!("{value:#x}"))
                    .unwrap_or_else(|| "-".to_string())
            ),
            Self::ImportBindingEvidence {
                dylib,
                name,
                address,
                offset,
                addend,
                binding_kind,
                source,
            } => write!(
                f,
                "binding-evidence {dylib}:{name} addr={} off={} addend={addend} kind={binding_kind:?} source={source:?}",
                address
                    .map(|value| format!("{value:#x}"))
                    .unwrap_or_else(|| "-".to_string()),
                offset
                    .map(|value| format!("{value:#x}"))
                    .unwrap_or_else(|| "-".to_string())
            ),
            Self::RelocationEvidence {
                address,
                kind,
                encoding,
                target,
                addend,
            } => write!(
                f,
                "reloc-evidence kind={kind} encoding={encoding} target={target} addend={addend} addr={address:#x}"
            ),
            Self::JumpTableCandidate {
                base,
                index_register,
                element_size,
            } => write!(
                f,
                "jump-table base={base:#x} index={index_register} elem_size={element_size}"
            ),
            Self::TableSlotResolved {
                table_base,
                slot_address,
                index_register,
                element_size,
                encoding,
                target,
            } => write!(
                f,
                "table-slot base={table_base:#x} slot={slot_address:#x} index={index_register} elem_size={element_size} encoding={encoding} target={target:#x}"
            ),
            Self::IndirectTargetResolved {
                via,
                target,
                reason,
            } => write!(f, "indirect-target via {via} -> {target:#x} ({reason})"),
            Self::Note(note) => f.write_str(note),
        }
    }
}

impl Reference {
    pub fn from_binding(binding: &ImportBindingRecord) -> Self {
        Self::ImportBinding {
            dylib: binding.dylib.clone(),
            name: binding.name.clone(),
            address: binding.address,
            offset: binding.offset,
            addend: binding.addend,
            binding_kind: binding.binding_kind,
            source: binding.source,
            is_weak: binding.is_weak,
        }
    }

    pub fn from_stub(stub: &StubEntry) -> Self {
        Self::Stub {
            stub_address: stub.stub_address,
            section: stub.section.clone(),
            pointer_section: stub.pointer_section.clone(),
            pointer_address: stub.pointer_address,
            helper_address: stub.helper_address,
            binding_ordinal: stub.binding_ordinal,
            stub_kind: stub.stub_kind.clone(),
            dylib: stub.dylib.clone(),
            name: stub.name.clone(),
            source: stub.source,
        }
    }

    pub fn from_stub_helper(helper: &StubHelperEntry) -> Self {
        Self::StubHelper {
            helper_address: helper.helper_address,
            target_stub: helper.target_stub,
            stub_section: helper.stub_section.clone(),
            pointer_address: helper.pointer_address,
            pointer_section: helper.pointer_section.clone(),
            binding_ordinal: helper.binding_ordinal,
            dylib: helper.dylib.clone(),
            name: helper.name.clone(),
        }
    }
}

impl Annotation {
    pub fn import_binding_evidence(binding: &ImportBindingRecord) -> Self {
        Self::ImportBindingEvidence {
            dylib: binding.dylib.clone(),
            name: binding.name.clone(),
            address: binding.address,
            offset: binding.offset,
            addend: binding.addend,
            binding_kind: binding.binding_kind,
            source: binding.source,
        }
    }

    pub fn relocation_evidence(relocation: &Relocation) -> Self {
        Self::RelocationEvidence {
            address: relocation.address,
            kind: relocation.kind.clone(),
            encoding: relocation.encoding.clone(),
            target: relocation.target.clone(),
            addend: relocation.addend,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedInstruction {
    pub address: u64,
    pub size: u8,
    pub opcode: u32,
    pub mnemonic: String,
    pub operands: Vec<Operand>,
    pub recovered_values: Vec<RecoveredValue>,
    pub references: Vec<Reference>,
    pub annotations: Vec<Annotation>,
}

impl DecodedInstruction {
    pub fn render(&self) -> String {
        if self.operands.is_empty() {
            self.mnemonic.clone()
        } else {
            format!(
                "{} {}",
                self.mnemonic,
                self.operands
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ControlFlowEdgeKind {
    Fallthrough,
    Branch,
    ConditionalBranch,
    Call,
    IndirectCall,
    IndirectBranch,
    Return,
}

impl fmt::Display for ControlFlowEdgeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Fallthrough => "fallthrough",
            Self::Branch => "branch",
            Self::ConditionalBranch => "conditional-branch",
            Self::Call => "call",
            Self::IndirectCall => "indirect-call",
            Self::IndirectBranch => "indirect-branch",
            Self::Return => "return",
        };
        f.write_str(text)
    }
}

impl ControlFlowEdgeKind {
    pub fn is_structural_successor(self) -> bool {
        matches!(
            self,
            Self::Fallthrough | Self::Branch | Self::ConditionalBranch | Self::IndirectBranch
        )
    }

    pub fn is_call(self) -> bool {
        matches!(self, Self::Call | Self::IndirectCall)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlFlowEdge {
    pub from_block: usize,
    pub to_block: Option<usize>,
    pub source_address: u64,
    pub target_address: Option<u64>,
    pub kind: ControlFlowEdgeKind,
    pub via: Option<String>,
}

impl ControlFlowEdge {
    pub fn is_structural_successor(&self) -> bool {
        self.to_block.is_some() && self.kind.is_structural_successor()
    }

    pub fn is_back_edge(&self) -> bool {
        let Some(to_block) = self.to_block else {
            return false;
        };
        matches!(
            self.kind,
            ControlFlowEdgeKind::Branch
                | ControlFlowEdgeKind::ConditionalBranch
                | ControlFlowEdgeKind::IndirectBranch
        ) && to_block <= self.from_block
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ControlFlowEdgeKindCounts {
    pub fallthrough_count: usize,
    pub branch_count: usize,
    pub conditional_branch_count: usize,
    pub call_count: usize,
    pub indirect_call_count: usize,
    pub indirect_branch_count: usize,
    pub return_count: usize,
}

impl ControlFlowEdgeKindCounts {
    pub fn from_edges(edges: &[ControlFlowEdge]) -> Self {
        let mut counts = Self::default();
        for edge in edges {
            match edge.kind {
                ControlFlowEdgeKind::Fallthrough => counts.fallthrough_count += 1,
                ControlFlowEdgeKind::Branch => counts.branch_count += 1,
                ControlFlowEdgeKind::ConditionalBranch => counts.conditional_branch_count += 1,
                ControlFlowEdgeKind::Call => counts.call_count += 1,
                ControlFlowEdgeKind::IndirectCall => counts.indirect_call_count += 1,
                ControlFlowEdgeKind::IndirectBranch => counts.indirect_branch_count += 1,
                ControlFlowEdgeKind::Return => counts.return_count += 1,
            }
        }
        counts
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BasicBlockTerminatorKind {
    Fallthrough,
    Branch,
    ConditionalBranch,
    Call,
    IndirectCall,
    IndirectBranch,
    Return,
    Trap,
    Unknown,
}

impl fmt::Display for BasicBlockTerminatorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Fallthrough => "fallthrough",
            Self::Branch => "branch",
            Self::ConditionalBranch => "conditional-branch",
            Self::Call => "call",
            Self::IndirectCall => "indirect-call",
            Self::IndirectBranch => "indirect-branch",
            Self::Return => "return",
            Self::Trap => "trap",
            Self::Unknown => "unknown",
        };
        f.write_str(text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasicBlock {
    pub id: usize,
    pub start_address: u64,
    pub end_address: u64,
    pub symbol_names: Vec<String>,
    pub function_start: bool,
    pub instruction_count: usize,
    pub terminator_address: u64,
    pub terminator_mnemonic: String,
    pub terminator_kind: BasicBlockTerminatorKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BasicBlockTerminatorKindCounts {
    pub fallthrough_count: usize,
    pub branch_count: usize,
    pub conditional_branch_count: usize,
    pub call_count: usize,
    pub indirect_call_count: usize,
    pub indirect_branch_count: usize,
    pub return_count: usize,
    pub trap_count: usize,
    pub unknown_count: usize,
}

impl BasicBlockTerminatorKindCounts {
    pub fn from_blocks(blocks: &[BasicBlock]) -> Self {
        let mut counts = Self::default();
        for block in blocks {
            match block.terminator_kind {
                BasicBlockTerminatorKind::Fallthrough => counts.fallthrough_count += 1,
                BasicBlockTerminatorKind::Branch => counts.branch_count += 1,
                BasicBlockTerminatorKind::ConditionalBranch => {
                    counts.conditional_branch_count += 1;
                }
                BasicBlockTerminatorKind::Call => counts.call_count += 1,
                BasicBlockTerminatorKind::IndirectCall => counts.indirect_call_count += 1,
                BasicBlockTerminatorKind::IndirectBranch => counts.indirect_branch_count += 1,
                BasicBlockTerminatorKind::Return => counts.return_count += 1,
                BasicBlockTerminatorKind::Trap => counts.trap_count += 1,
                BasicBlockTerminatorKind::Unknown => counts.unknown_count += 1,
            }
        }
        counts
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyTargetUse {
    pub instruction_address: u64,
    pub target_address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyIndirectUse {
    pub instruction_address: u64,
    pub kind: ControlFlowEdgeKind,
    pub via: String,
    pub resolved_target: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyImportUse {
    pub instruction_address: u64,
    pub dylib: String,
    pub name: String,
    pub address: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyRecoveredValueUse {
    pub instruction_address: u64,
    pub register: String,
    pub value: u64,
    pub kind: RecoveredValueKind,
    pub source: RecoveredValueSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyJumpTableUse {
    pub instruction_address: u64,
    pub table_base: u64,
    pub index_register: String,
    pub element_size: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DisassemblyObjcReferenceKind {
    Selector,
    Class,
    MethodList,
    MessageSend,
}

impl fmt::Display for DisassemblyObjcReferenceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Selector => "selector",
            Self::Class => "class",
            Self::MethodList => "method-list",
            Self::MessageSend => "message-send",
        };
        f.write_str(text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyObjcUse {
    pub instruction_address: u64,
    pub target_address: u64,
    pub resolved_address: Option<u64>,
    pub kind: DisassemblyObjcReferenceKind,
    pub name: Option<String>,
    pub import_dylib: Option<String>,
    pub import_symbol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyCacheLinkUse {
    pub instruction_address: u64,
    pub symbol_name: String,
    pub dylib: String,
    pub provider_image_id: String,
    pub provider_install_name: String,
    pub provider_member_name: String,
    pub provider_kind: String,
    pub target_dylib: Option<String>,
    pub target_symbol: Option<String>,
    pub resolved_target_image_id: Option<String>,
    pub resolved_target_install_name: Option<String>,
    pub resolved_target_member_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyTargetSummary {
    pub target_address: u64,
    pub count: usize,
    pub first_instruction_address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyImportSummary {
    pub dylib: String,
    pub name: String,
    pub address: Option<u64>,
    pub count: usize,
    pub first_instruction_address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyIndirectControlSummary {
    pub kind: ControlFlowEdgeKind,
    pub via: String,
    pub resolved_target: Option<u64>,
    pub count: usize,
    pub first_instruction_address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyJumpTableSummary {
    pub table_base: u64,
    pub index_register: String,
    pub element_size: u8,
    pub count: usize,
    pub first_instruction_address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyCacheLinkSummary {
    pub symbol_name: String,
    pub dylib: String,
    pub provider_image_id: String,
    pub provider_install_name: String,
    pub provider_member_name: String,
    pub provider_kind: String,
    pub target_dylib: Option<String>,
    pub target_symbol: Option<String>,
    pub resolved_target_image_id: Option<String>,
    pub resolved_target_install_name: Option<String>,
    pub resolved_target_member_name: Option<String>,
    pub count: usize,
    pub first_instruction_address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyObjcReferenceSummary {
    pub kind: DisassemblyObjcReferenceKind,
    pub name: Option<String>,
    pub target_address: u64,
    pub resolved_address: Option<u64>,
    pub import_dylib: Option<String>,
    pub import_symbol: Option<String>,
    pub count: usize,
    pub first_instruction_address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyRecoveredValueSummary {
    pub register: String,
    pub value: u64,
    pub kind: RecoveredValueKind,
    pub source: RecoveredValueSource,
    pub count: usize,
    pub first_instruction_address: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DisassemblyOverview {
    pub call_targets: Vec<DisassemblyTargetSummary>,
    pub branch_targets: Vec<DisassemblyTargetSummary>,
    pub indirect_controls: Vec<DisassemblyIndirectControlSummary>,
    pub jump_tables: Vec<DisassemblyJumpTableSummary>,
    pub data_targets: Vec<DisassemblyTargetSummary>,
    pub imports: Vec<DisassemblyImportSummary>,
    pub cache_links: Vec<DisassemblyCacheLinkSummary>,
    pub objc_references: Vec<DisassemblyObjcReferenceSummary>,
    pub recovered_values: Vec<DisassemblyRecoveredValueSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblySummary {
    pub basic_block_count: usize,
    pub symbolicated_block_count: usize,
    pub function_start_block_count: usize,
    pub entry_block_count: usize,
    pub exit_block_count: usize,
    pub primary_entry_reachable_block_count: usize,
    pub disconnected_block_count: usize,
    pub edge_count: usize,
    pub structural_edge_count: usize,
    pub call_edge_count: usize,
    pub back_edge_count: usize,
    pub loop_header_count: usize,
    pub edge_kind_counts: ControlFlowEdgeKindCounts,
    pub terminator_kind_counts: BasicBlockTerminatorKindCounts,
    pub direct_call_count: usize,
    pub indirect_call_count: usize,
    pub branch_count: usize,
    pub return_count: usize,
    pub data_reference_count: usize,
    pub import_count: usize,
    pub objc_selector_count: usize,
    pub objc_class_count: usize,
    pub objc_method_list_count: usize,
    pub objc_message_send_count: usize,
    pub cache_link_count: usize,
    pub recovered_value_count: usize,
    pub jump_table_count: usize,
    pub unresolved_indirect_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyMetrics {
    pub decoded_byte_count: usize,
    pub reference_count: usize,
    pub annotation_count: usize,
    pub max_instruction_reference_count: usize,
    pub max_instruction_annotation_count: usize,
    pub max_basic_block_instruction_count: usize,
    pub intra_window_edge_count: usize,
    pub external_target_edge_count: usize,
    pub unresolved_target_edge_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyAnalysis {
    pub target: String,
    pub start_address: u64,
    pub end_address: u64,
    pub instruction_count: usize,
    pub metrics: DisassemblyMetrics,
    pub basic_blocks: Vec<BasicBlock>,
    pub edges: Vec<ControlFlowEdge>,
    pub direct_calls: Vec<DisassemblyTargetUse>,
    pub branch_targets: Vec<DisassemblyTargetUse>,
    pub data_references: Vec<DisassemblyTargetUse>,
    pub indirect_controls: Vec<DisassemblyIndirectUse>,
    pub imports: Vec<DisassemblyImportUse>,
    pub objc_references: Vec<DisassemblyObjcUse>,
    pub cache_links: Vec<DisassemblyCacheLinkUse>,
    pub overview: DisassemblyOverview,
    pub recovered_values: Vec<DisassemblyRecoveredValueUse>,
    pub jump_tables: Vec<DisassemblyJumpTableUse>,
    pub summary: DisassemblySummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisassemblyTarget {
    Symbol(String),
    Address(u64),
    Section(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyRequest {
    pub target: DisassemblyTarget,
    pub max_instructions: Option<usize>,
    pub limit: Option<DisassemblyLimit>,
    pub include_annotations: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisassemblyOptions {
    pub include_annotations: bool,
    pub include_value_flow: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyResult {
    pub target: String,
    pub start_address: u64,
    pub bytes_len: usize,
    pub decoded_bytes: usize,
    pub end_address: u64,
    pub instruction_count: usize,
    pub stop_reason: DisassemblyStopReason,
    pub instructions: Vec<DecodedInstruction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyRequestV2 {
    pub target: DisassemblyTarget,
    pub range: Option<Range<u64>>,
    pub limit: DisassemblyLimit,
    pub options: DisassemblyOptions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisassemblyResultV2 {
    pub target: String,
    pub start_address: u64,
    pub decoded_bytes: usize,
    pub end_address: u64,
    pub instruction_count: usize,
    pub stop_reason: DisassemblyStopReason,
    pub instructions: Vec<DecodedInstruction>,
}

impl DisassemblyRequestV2 {
    pub fn with_range(mut self, range: Option<Range<u64>>) -> Self {
        self.range = range;
        self
    }

    pub fn has_valid_range(&self) -> bool {
        self.range
            .as_ref()
            .map(|range| range.start < range.end)
            .unwrap_or(true)
    }

    pub fn range_contains(&self, address: u64) -> bool {
        self.range
            .as_ref()
            .map(|range| range.contains(&address))
            .unwrap_or(true)
    }

    pub fn effective_instruction_cap(&self) -> Option<usize> {
        self.limit.instruction_cap()
    }
}

impl DisassemblyResultV2 {
    pub fn bytes_len_compat(&self) -> usize {
        self.decoded_bytes
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisassemblyLimit {
    Instructions(usize),
    Bytes(usize),
    Unlimited,
}

impl DisassemblyLimit {
    pub fn instruction_cap(self) -> Option<usize> {
        match self {
            Self::Instructions(count) => Some(count),
            Self::Bytes(bytes) => Some(bytes.div_ceil(4)),
            Self::Unlimited => None,
        }
    }
}

pub fn effective_instruction_limit_v2(request: &DisassemblyRequestV2) -> Option<usize> {
    request.effective_instruction_cap()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisassemblyStopReason {
    InstructionLimitReached,
    ByteLimitReached,
    WindowClipped,
    InputExhausted,
    DecodeHalt,
    TargetRangeEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RecoveredValueKind {
    Address,
    CString,
    Literal,
    ImportPointer,
    StubAddress,
    ExportAddress,
    FunctionPointer,
    ObjcSelector,
    ObjcClass,
    ObjcMethodList,
    JumpTableBase,
    UnknownData,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RecoveredValueSource {
    Adr,
    AdrpAdd,
    AdrpLoad,
    TableLoad,
    RelativeTableLoad,
    LiteralLoad,
    MoveWide,
    StubMetadata,
    ObjcMetadata,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredValue {
    pub register: String,
    pub value: u64,
    pub kind: RecoveredValueKind,
    pub source: RecoveredValueSource,
}

impl Default for DisassemblyOptions {
    fn default() -> Self {
        Self {
            include_annotations: true,
            include_value_flow: false,
        }
    }
}

impl DisassemblyRequest {
    pub fn legacy(target: DisassemblyTarget, max_instructions: Option<usize>) -> Self {
        Self {
            target,
            max_instructions,
            limit: None,
            include_annotations: true,
        }
    }

    pub fn options(&self) -> DisassemblyOptions {
        DisassemblyOptions {
            include_annotations: self.include_annotations,
            include_value_flow: false,
        }
    }

    pub fn effective_limit(&self) -> DisassemblyLimit {
        match self.limit {
            Some(limit) => limit,
            None => self
                .max_instructions
                .map(DisassemblyLimit::Instructions)
                .unwrap_or(DisassemblyLimit::Unlimited),
        }
    }

    pub fn to_v2(&self) -> DisassemblyRequestV2 {
        DisassemblyRequestV2::from(self)
    }
}

impl From<&DisassemblyRequest> for DisassemblyRequestV2 {
    fn from(value: &DisassemblyRequest) -> Self {
        Self {
            target: value.target.clone(),
            range: None,
            limit: value.effective_limit(),
            options: value.options(),
        }
    }
}

impl DisassemblyResult {
    pub fn to_v2(&self) -> DisassemblyResultV2 {
        DisassemblyResultV2::from(self)
    }
}

impl From<&DisassemblyResult> for DisassemblyResultV2 {
    fn from(value: &DisassemblyResult) -> Self {
        Self {
            target: value.target.clone(),
            start_address: value.start_address,
            decoded_bytes: value.decoded_bytes,
            end_address: value.end_address,
            instruction_count: value.instruction_count,
            stop_reason: value.stop_reason,
            instructions: value.instructions.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedCacheSource {
    File(PathBuf),
    Memory { label: Option<String> },
}

impl SharedCacheSource {
    pub fn file_path(&self) -> Option<&Path> {
        match self {
            Self::File(path) => Some(path.as_path()),
            Self::Memory { .. } => None,
        }
    }

    pub fn memory_label(&self) -> Option<&str> {
        match self {
            Self::File(_) => None,
            Self::Memory { label } => label.as_deref(),
        }
    }

    pub fn default_path(&self) -> PathBuf {
        match self {
            Self::File(path) => path.clone(),
            Self::Memory { label } => label
                .clone()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("<shared-cache-memory>")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedCacheHeader {
    pub cache_uuid: String,
    pub architecture: Architecture,
    pub mapping_count: u32,
    pub image_count: u32,
    pub base_address: Option<u64>,
    pub has_local_symbols: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedCacheMemberRole {
    Root,
    Subcache,
    Symbols,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedCacheMember {
    pub role: SharedCacheMemberRole,
    pub path: PathBuf,
    pub file_size: u64,
    pub suffix: Option<String>,
    pub uuid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedCacheMapping {
    pub member_index: usize,
    pub cache_vmaddr: u64,
    pub size: u64,
    pub member_file_offset: u64,
}

impl SharedCacheMapping {
    pub fn cache_vmaddr_range(&self) -> Option<Range<u64>> {
        self.cache_vmaddr
            .checked_add(self.size)
            .map(|end| self.cache_vmaddr..end)
    }

    pub fn contains_cache_vmaddr(&self, cache_vmaddr: u64) -> bool {
        self.cache_vmaddr_range()
            .map(|range| range.contains(&cache_vmaddr))
            .unwrap_or(false)
    }

    pub fn member_file_offset_for_vmaddr(&self, cache_vmaddr: u64) -> Option<u64> {
        if !self.contains_cache_vmaddr(cache_vmaddr) {
            return None;
        }
        let delta = cache_vmaddr.checked_sub(self.cache_vmaddr)?;
        self.member_file_offset.checked_add(delta)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CacheImageId {
    cache_uuid: String,
    image_index: u32,
    value: String,
}

impl CacheImageId {
    pub fn new(cache_uuid: impl Into<String>, image_index: u32) -> Self {
        let cache_uuid = cache_uuid.into();
        let value = format!("{cache_uuid}:{image_index}");
        Self {
            cache_uuid,
            image_index,
            value,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        let (cache_uuid, image_index) = value.rsplit_once(':')?;
        let image_index = image_index.parse::<u32>().ok()?;
        Some(Self::new(cache_uuid.to_string(), image_index))
    }

    pub fn cache_uuid(&self) -> &str {
        self.cache_uuid.as_str()
    }

    pub fn image_index(&self) -> u32 {
        self.image_index
    }

    pub fn as_str(&self) -> &str {
        self.value.as_str()
    }
}

impl fmt::Display for CacheImageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.value.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheImageRecord {
    pub id: CacheImageId,
    pub image_index: u32,
    pub install_name: String,
    pub basename: String,
    pub image_base_vmaddr: u64,
    pub image_size: u64,
    pub member_index: usize,
}

impl CacheImageRecord {
    pub fn contains_cache_vmaddr(&self, cache_vmaddr: u64) -> bool {
        self.cache_vmaddr_range()
            .map(|range| range.contains(&cache_vmaddr))
            .unwrap_or(false)
    }

    pub fn cache_vmaddr_range(&self) -> Option<Range<u64>> {
        self.image_base_vmaddr
            .checked_add(self.image_size)
            .map(|end| self.image_base_vmaddr..end)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolicationMatch {
    pub image_id: CacheImageId,
    pub image_install_name: String,
    pub symbol_name: String,
    pub symbol_vmaddr: u64,
    pub cache_vmaddr: u64,
    pub image_base_vmaddr: u64,
    pub image_offset: u64,
    pub member_name: String,
    pub member_file_offset: Option<u64>,
    pub symbol_source: CacheSymbolSource,
    pub exact: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheSymbolSource {
    Export,
    Local,
}

impl fmt::Display for CacheSymbolSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Export => f.write_str("export"),
            Self::Local => f.write_str("local"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedImageProvenance {
    pub cache_uuid: String,
    pub image_id: CacheImageId,
    pub install_name: String,
    pub basename: String,
    pub image_base_vmaddr: u64,
    pub member_name: String,
    pub local_symbols_available: bool,
}

#[derive(Debug, Clone)]
pub struct ProjectedBinaryImage {
    pub provenance: ProjectedImageProvenance,
    pub image: BinaryImage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheMappingContext {
    pub member_name: String,
    pub mapping_base_vmaddr: u64,
    pub mapping_size: u64,
    pub member_file_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheLookupResult {
    ExactSymbol {
        cache_vmaddr: u64,
        mapping: CacheMappingContext,
        image: ProjectedImageProvenance,
        symbol: SymbolicationMatch,
    },
    NearestSymbol {
        cache_vmaddr: u64,
        mapping: CacheMappingContext,
        image: ProjectedImageProvenance,
        symbol: SymbolicationMatch,
        distance: u64,
    },
    MappingOnly {
        cache_vmaddr: u64,
        mapping: CacheMappingContext,
        image: Option<ProjectedImageProvenance>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheSymbolProviderKind {
    Export,
    Reexport,
}

impl fmt::Display for CacheSymbolProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Export => f.write_str("export"),
            Self::Reexport => f.write_str("reexport"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheImageDependencyRecord {
    pub source_image: ProjectedImageProvenance,
    pub target_dylib_install_name: String,
    pub target_image: Option<ProjectedImageProvenance>,
    pub within_cache: bool,
    pub reference_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheDependentRecord {
    pub dependent_image: ProjectedImageProvenance,
    pub dependency_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheReexportRecord {
    pub source_image: ProjectedImageProvenance,
    pub export_name: String,
    pub target_dylib: String,
    pub target_symbol: Option<String>,
    pub resolved_target_image: Option<ProjectedImageProvenance>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheSymbolProviderRecord {
    pub provider_image: ProjectedImageProvenance,
    pub symbol_name: String,
    pub provider_kind: CacheSymbolProviderKind,
    pub target_dylib: Option<String>,
    pub target_symbol: Option<String>,
    pub resolved_target_image: Option<ProjectedImageProvenance>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheSymbolImporterRecord {
    pub importer_image: ProjectedImageProvenance,
    pub symbol_name: String,
    pub dylib_name: String,
    pub import_binding_kind: Option<ImportBindingKind>,
    pub import_binding_source: Option<ImportBindingSource>,
    pub resolved_provider_image: Option<ProjectedImageProvenance>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedCacheValidationError {
    MissingMembers,
    MissingMappings,
    MissingImages,
    HeaderMappingCountMismatch,
    HeaderImageCountMismatch,
    MappingMemberOutOfRange,
    ImageMemberOutOfRange,
    ZeroSizedMapping,
    ZeroSizedImage,
    InvalidCacheImageIdFormat,
    CacheImageIdMismatch,
    DuplicateCacheImageId,
    DuplicateInstallName,
}

impl fmt::Display for SharedCacheValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingMembers => f.write_str("shared cache must expose at least one member"),
            Self::MissingMappings => f.write_str("shared cache must expose at least one mapping"),
            Self::MissingImages => f.write_str("shared cache must expose at least one image"),
            Self::HeaderMappingCountMismatch => {
                f.write_str("shared cache header mapping count does not match inventory")
            }
            Self::HeaderImageCountMismatch => {
                f.write_str("shared cache header image count does not match inventory")
            }
            Self::MappingMemberOutOfRange => {
                f.write_str("shared cache mapping references an out-of-range member index")
            }
            Self::ImageMemberOutOfRange => {
                f.write_str("shared cache image references an out-of-range member index")
            }
            Self::ZeroSizedMapping => f.write_str("shared cache mapping must have a non-zero size"),
            Self::ZeroSizedImage => f.write_str("shared cache image must have a non-zero size"),
            Self::InvalidCacheImageIdFormat => {
                f.write_str("cache image id must follow <cache_uuid>:<image_index>")
            }
            Self::CacheImageIdMismatch => {
                f.write_str("cache image id must match header cache uuid and image index")
            }
            Self::DuplicateCacheImageId => {
                f.write_str("shared cache cannot expose duplicate image ids")
            }
            Self::DuplicateInstallName => {
                f.write_str("shared cache cannot expose duplicate install names")
            }
        }
    }
}

impl std::error::Error for SharedCacheValidationError {}

#[derive(Debug, Clone)]
pub struct SharedCacheBuilder {
    source: SharedCacheSource,
    path: PathBuf,
    header: SharedCacheHeader,
    members: Vec<SharedCacheMember>,
    mappings: Vec<SharedCacheMapping>,
    images: Vec<CacheImageRecord>,
}

pub struct SharedCache {
    source: SharedCacheSource,
    path: PathBuf,
    header: SharedCacheHeader,
    members: Vec<SharedCacheMember>,
    mappings: Vec<SharedCacheMapping>,
    images: Vec<CacheImageRecord>,
    image_id_index_cache: OnceLock<BTreeMap<CacheImageId, usize>>,
    image_install_name_index_cache: OnceLock<BTreeMap<String, usize>>,
    image_basename_index_cache: OnceLock<BTreeMap<String, Vec<usize>>>,
    mapping_start_index_cache: OnceLock<BTreeMap<u64, usize>>,
}

impl fmt::Debug for SharedCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedCache")
            .field("path", &self.path)
            .field("source", &self.source)
            .field("header", &self.header)
            .field("members", &self.members)
            .field("mappings", &self.mappings)
            .field("images", &self.images)
            .finish()
    }
}

impl SharedCache {
    pub fn new(
        source: SharedCacheSource,
        path: PathBuf,
        header: SharedCacheHeader,
        members: Vec<SharedCacheMember>,
        mappings: Vec<SharedCacheMapping>,
        images: Vec<CacheImageRecord>,
    ) -> Result<Self, SharedCacheValidationError> {
        SharedCacheBuilder {
            source,
            path,
            header,
            members,
            mappings,
            images,
        }
        .build()
    }

    pub fn from_file_inventory(
        path: PathBuf,
        header: SharedCacheHeader,
        members: Vec<SharedCacheMember>,
        mappings: Vec<SharedCacheMapping>,
        images: Vec<CacheImageRecord>,
    ) -> Result<Self, SharedCacheValidationError> {
        Self::new(
            SharedCacheSource::File(path.clone()),
            path,
            header,
            members,
            mappings,
            images,
        )
    }

    pub fn from_memory_inventory(
        label: Option<String>,
        header: SharedCacheHeader,
        members: Vec<SharedCacheMember>,
        mappings: Vec<SharedCacheMapping>,
        images: Vec<CacheImageRecord>,
    ) -> Result<Self, SharedCacheValidationError> {
        let source = SharedCacheSource::Memory {
            label: label.clone(),
        };
        Self::new(
            source,
            SharedCacheSource::Memory { label }.default_path(),
            header,
            members,
            mappings,
            images,
        )
    }

    pub fn builder(
        source: SharedCacheSource,
        path: PathBuf,
        header: SharedCacheHeader,
    ) -> SharedCacheBuilder {
        SharedCacheBuilder {
            source,
            path,
            header,
            members: Vec::new(),
            mappings: Vec::new(),
            images: Vec::new(),
        }
    }

    pub fn source_path(&self) -> Option<&Path> {
        self.source.file_path()
    }

    pub fn source(&self) -> &SharedCacheSource {
        &self.source
    }

    pub fn path(&self) -> &Path {
        self.path.as_path()
    }

    pub fn header(&self) -> &SharedCacheHeader {
        &self.header
    }

    pub fn members(&self) -> &[SharedCacheMember] {
        &self.members
    }

    pub fn mappings(&self) -> &[SharedCacheMapping] {
        &self.mappings
    }

    pub fn images(&self) -> &[CacheImageRecord] {
        &self.images
    }

    pub fn image_id_index(&self) -> BTreeMap<CacheImageId, usize> {
        self.image_id_index_cached().clone()
    }

    pub fn image_install_name_index(&self) -> BTreeMap<String, usize> {
        self.image_install_name_index_cached().clone()
    }

    pub fn image_basename_index(&self) -> BTreeMap<String, Vec<usize>> {
        self.image_basename_index_cached().clone()
    }

    pub fn mapping_start_index(&self) -> BTreeMap<u64, usize> {
        self.mapping_start_index_cached().clone()
    }

    pub fn image_id_index_cached(&self) -> &BTreeMap<CacheImageId, usize> {
        self.image_id_index_cache
            .get_or_init(|| Self::build_image_id_index(&self.images))
    }

    pub fn image_install_name_index_cached(&self) -> &BTreeMap<String, usize> {
        self.image_install_name_index_cache
            .get_or_init(|| Self::build_image_install_name_index(&self.images))
    }

    pub fn image_basename_index_cached(&self) -> &BTreeMap<String, Vec<usize>> {
        self.image_basename_index_cache
            .get_or_init(|| Self::build_image_basename_index(&self.images))
    }

    pub fn mapping_start_index_cached(&self) -> &BTreeMap<u64, usize> {
        self.mapping_start_index_cache
            .get_or_init(|| Self::build_mapping_start_index(&self.mappings))
    }

    pub fn image_by_id(&self, id: &CacheImageId) -> Option<&CacheImageRecord> {
        self.image_id_index_cached()
            .get(id)
            .and_then(|position| self.images.get(*position))
    }

    pub fn image_by_id_str(&self, id: &str) -> Option<&CacheImageRecord> {
        let id = CacheImageId::parse(id)?;
        self.image_by_id(&id)
    }

    pub fn image_by_install_name(&self, install_name: &str) -> Option<&CacheImageRecord> {
        self.image_install_name_index_cached()
            .get(install_name)
            .and_then(|position| self.images.get(*position))
    }

    pub fn images_by_basename(&self, basename: &str) -> Vec<&CacheImageRecord> {
        self.image_basename_index_cached()
            .get(basename)
            .map(|positions| {
                positions
                    .iter()
                    .filter_map(|position| self.images.get(*position))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn image_by_basename_unique(&self, basename: &str) -> Option<&CacheImageRecord> {
        let positions = self.image_basename_index_cached().get(basename)?;
        if positions.len() == 1 {
            return positions
                .first()
                .and_then(|position| self.images.get(*position));
        }
        None
    }

    pub fn mapping_for_vm_address(&self, cache_vmaddr: u64) -> Option<&SharedCacheMapping> {
        let mapping_index = self
            .mapping_start_index_cached()
            .range(..=cache_vmaddr)
            .next_back()
            .map(|(_, index)| *index)?;
        let mapping = self.mappings.get(mapping_index)?;
        if mapping.contains_cache_vmaddr(cache_vmaddr) {
            Some(mapping)
        } else {
            None
        }
    }

    pub fn image_for_vm_address(&self, cache_vmaddr: u64) -> Option<&CacheImageRecord> {
        self.images
            .iter()
            .find(|image| image.contains_cache_vmaddr(cache_vmaddr))
    }

    pub fn image_offset_for_vm_address(
        &self,
        image: &CacheImageRecord,
        cache_vmaddr: u64,
    ) -> Option<u64> {
        if image.contains_cache_vmaddr(cache_vmaddr) {
            cache_vmaddr.checked_sub(image.image_base_vmaddr)
        } else {
            None
        }
    }

    fn build_image_id_index(images: &[CacheImageRecord]) -> BTreeMap<CacheImageId, usize> {
        let mut index = BTreeMap::<CacheImageId, usize>::new();
        for (position, image) in images.iter().enumerate() {
            index.insert(image.id.clone(), position);
        }
        index
    }

    fn build_image_install_name_index(images: &[CacheImageRecord]) -> BTreeMap<String, usize> {
        let mut index = BTreeMap::<String, usize>::new();
        for (position, image) in images.iter().enumerate() {
            index.insert(image.install_name.clone(), position);
        }
        index
    }

    fn build_image_basename_index(images: &[CacheImageRecord]) -> BTreeMap<String, Vec<usize>> {
        let mut index = BTreeMap::<String, Vec<usize>>::new();
        for (position, image) in images.iter().enumerate() {
            index
                .entry(image.basename.clone())
                .or_default()
                .push(position);
        }
        index
    }

    fn build_mapping_start_index(mappings: &[SharedCacheMapping]) -> BTreeMap<u64, usize> {
        let mut index = BTreeMap::<u64, usize>::new();
        for (position, mapping) in mappings.iter().enumerate() {
            index.insert(mapping.cache_vmaddr, position);
        }
        index
    }
}

impl SharedCacheBuilder {
    pub fn with_members(mut self, members: Vec<SharedCacheMember>) -> Self {
        self.members = members;
        self
    }

    pub fn with_mappings(mut self, mappings: Vec<SharedCacheMapping>) -> Self {
        self.mappings = mappings;
        self
    }

    pub fn with_images(mut self, images: Vec<CacheImageRecord>) -> Self {
        self.images = images;
        self
    }

    pub fn build(self) -> Result<SharedCache, SharedCacheValidationError> {
        if self.members.is_empty() {
            return Err(SharedCacheValidationError::MissingMembers);
        }
        if self.mappings.is_empty() {
            return Err(SharedCacheValidationError::MissingMappings);
        }
        if self.images.is_empty() {
            return Err(SharedCacheValidationError::MissingImages);
        }
        if self.header.mapping_count != self.mappings.len() as u32 {
            return Err(SharedCacheValidationError::HeaderMappingCountMismatch);
        }
        if self.header.image_count != self.images.len() as u32 {
            return Err(SharedCacheValidationError::HeaderImageCountMismatch);
        }

        let member_count = self.members.len();
        for mapping in &self.mappings {
            if mapping.size == 0 {
                return Err(SharedCacheValidationError::ZeroSizedMapping);
            }
            if mapping.member_index >= member_count {
                return Err(SharedCacheValidationError::MappingMemberOutOfRange);
            }
        }

        let mut id_seen = BTreeMap::<CacheImageId, usize>::new();
        let mut install_name_seen = BTreeMap::<String, usize>::new();
        for image in &self.images {
            if image.image_size == 0 {
                return Err(SharedCacheValidationError::ZeroSizedImage);
            }
            if image.member_index >= member_count {
                return Err(SharedCacheValidationError::ImageMemberOutOfRange);
            }
            if CacheImageId::parse(image.id.as_str()).is_none() {
                return Err(SharedCacheValidationError::InvalidCacheImageIdFormat);
            }
            let expected_id = CacheImageId::new(self.header.cache_uuid.clone(), image.image_index);
            if image.id != expected_id {
                return Err(SharedCacheValidationError::CacheImageIdMismatch);
            }
            if id_seen
                .insert(image.id.clone(), image.image_index as usize)
                .is_some()
            {
                return Err(SharedCacheValidationError::DuplicateCacheImageId);
            }
            if install_name_seen
                .insert(image.install_name.clone(), image.image_index as usize)
                .is_some()
            {
                return Err(SharedCacheValidationError::DuplicateInstallName);
            }
        }

        Ok(SharedCache {
            source: self.source,
            path: self.path,
            header: self.header,
            members: self.members,
            mappings: self.mappings,
            images: self.images,
            image_id_index_cache: OnceLock::new(),
            image_install_name_index_cache: OnceLock::new(),
            image_basename_index_cache: OnceLock::new(),
            mapping_start_index_cache: OnceLock::new(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinaryImageValidationError {
    MissingAvailableSlices,
    MissingSelectedSlice,
    MultipleSelectedSlices,
    SelectedSliceMismatch,
}

impl fmt::Display for BinaryImageValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingAvailableSlices => {
                f.write_str("binary image must expose at least one slice")
            }
            Self::MissingSelectedSlice => {
                f.write_str("binary image must expose one selected slice descriptor")
            }
            Self::MultipleSelectedSlices => {
                f.write_str("binary image cannot expose multiple selected slice descriptors")
            }
            Self::SelectedSliceMismatch => {
                f.write_str("selected slice descriptor must match slice info and architecture")
            }
        }
    }
}

impl std::error::Error for BinaryImageValidationError {}

#[derive(Debug, Clone)]
pub struct BinaryImageBuilder {
    source: BinarySource,
    path: PathBuf,
    format: BinaryFormat,
    architecture: Architecture,
    endianness: Endianness,
    entry_point: Option<u64>,
    platform: Option<Platform>,
    slice: SliceInfo,
    available_slices: Vec<SliceDescriptor>,
    segments: Vec<Segment>,
    sections: Vec<Section>,
    symbols: Vec<Symbol>,
    imports: Vec<Import>,
    relocations: Vec<Relocation>,
    objc: ObjcMetadata,
    dyld: DyldMetadata,
    data: Arc<[u8]>,
    diagnostics: Vec<LoadDiagnostic>,
}

pub struct BinaryImage {
    source: BinarySource,
    path: PathBuf,
    format: BinaryFormat,
    architecture: Architecture,
    endianness: Endianness,
    entry_point: Option<u64>,
    platform: Option<Platform>,
    slice: SliceInfo,
    available_slices: Vec<SliceDescriptor>,
    segments: Vec<Segment>,
    sections: Vec<Section>,
    symbols: Vec<Symbol>,
    imports: Vec<Import>,
    relocations: Vec<Relocation>,
    objc: ObjcMetadata,
    dyld: DyldMetadata,
    data: Arc<[u8]>,
    diagnostics: Vec<LoadDiagnostic>,
    section_name_index_cache: OnceLock<BTreeMap<String, Vec<usize>>>,
    symbol_name_index_cache: OnceLock<BTreeMap<String, Vec<usize>>>,
    import_name_index_cache: OnceLock<BTreeMap<String, Vec<usize>>>,
    relocation_address_index_cache: OnceLock<BTreeMap<u64, Vec<usize>>>,
}

impl Clone for BinaryImage {
    fn clone(&self) -> Self {
        Self {
            source: self.source.clone(),
            path: self.path.clone(),
            format: self.format,
            architecture: self.architecture,
            endianness: self.endianness,
            entry_point: self.entry_point,
            platform: self.platform.clone(),
            slice: self.slice.clone(),
            available_slices: self.available_slices.clone(),
            segments: self.segments.clone(),
            sections: self.sections.clone(),
            symbols: self.symbols.clone(),
            imports: self.imports.clone(),
            relocations: self.relocations.clone(),
            objc: self.objc.clone(),
            dyld: self.dyld.clone(),
            data: self.data.clone(),
            diagnostics: self.diagnostics.clone(),
            section_name_index_cache: OnceLock::new(),
            symbol_name_index_cache: OnceLock::new(),
            import_name_index_cache: OnceLock::new(),
            relocation_address_index_cache: OnceLock::new(),
        }
    }
}

impl fmt::Debug for BinaryImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BinaryImage")
            .field("path", &self.path)
            .field("format", &self.format)
            .field("source", &self.source)
            .field("architecture", &self.architecture)
            .field("endianness", &self.endianness)
            .field("entry_point", &self.entry_point)
            .field("platform", &self.platform)
            .field("slice", &self.slice)
            .field("available_slices", &self.available_slices)
            .field("segments", &self.segments)
            .field("sections", &self.sections)
            .field("symbols", &self.symbols)
            .field("imports", &self.imports)
            .field("relocations", &self.relocations)
            .field("objc", &self.objc)
            .field("dyld", &self.dyld)
            .field("diagnostics", &self.diagnostics)
            .finish()
    }
}

impl BinaryImage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source: BinarySource,
        path: PathBuf,
        format: BinaryFormat,
        architecture: Architecture,
        endianness: Endianness,
        entry_point: Option<u64>,
        platform: Option<Platform>,
        slice: SliceInfo,
        available_slices: Vec<SliceDescriptor>,
        segments: Vec<Segment>,
        sections: Vec<Section>,
        symbols: Vec<Symbol>,
        imports: Vec<Import>,
        relocations: Vec<Relocation>,
        objc: ObjcMetadata,
        dyld: DyldMetadata,
        data: Arc<[u8]>,
    ) -> Self {
        BinaryImageBuilder {
            source,
            path,
            format,
            architecture,
            endianness,
            entry_point,
            platform,
            slice,
            available_slices,
            segments,
            sections,
            symbols,
            imports,
            relocations,
            objc,
            dyld,
            data,
            diagnostics: Vec::new(),
        }
        .build()
        .expect("BinaryImage::new received invalid slice inventory")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_file_bytes(
        path: PathBuf,
        format: BinaryFormat,
        architecture: Architecture,
        endianness: Endianness,
        entry_point: Option<u64>,
        platform: Option<Platform>,
        slice: SliceInfo,
        segments: Vec<Segment>,
        sections: Vec<Section>,
        symbols: Vec<Symbol>,
        imports: Vec<Import>,
        relocations: Vec<Relocation>,
        objc: ObjcMetadata,
        dyld: DyldMetadata,
        data: Arc<[u8]>,
    ) -> Self {
        Self::builder(
            BinarySource::File(path.clone()),
            path,
            format,
            architecture,
            endianness,
            entry_point,
            platform,
            slice.clone(),
            segments,
            sections,
            symbols,
            imports,
            relocations,
            objc,
            dyld,
            data,
        )
        .with_available_slices(vec![SliceDescriptor::from_selected_slice(
            &slice,
            architecture,
        )])
        .build()
        .expect("BinaryImage::from_file_bytes received invalid slice inventory")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_memory_bytes(
        label: Option<String>,
        format: BinaryFormat,
        architecture: Architecture,
        endianness: Endianness,
        entry_point: Option<u64>,
        platform: Option<Platform>,
        slice: SliceInfo,
        segments: Vec<Segment>,
        sections: Vec<Section>,
        symbols: Vec<Symbol>,
        imports: Vec<Import>,
        relocations: Vec<Relocation>,
        objc: ObjcMetadata,
        dyld: DyldMetadata,
        data: Arc<[u8]>,
    ) -> Self {
        let source = BinarySource::Memory {
            label: label.clone(),
        };
        Self::builder(
            source,
            BinarySource::Memory { label }.default_path(),
            format,
            architecture,
            endianness,
            entry_point,
            platform,
            slice.clone(),
            segments,
            sections,
            symbols,
            imports,
            relocations,
            objc,
            dyld,
            data,
        )
        .with_available_slices(vec![SliceDescriptor::from_selected_slice(
            &slice,
            architecture,
        )])
        .build()
        .expect("BinaryImage::from_memory_bytes received invalid slice inventory")
    }

    #[allow(clippy::too_many_arguments)]
    pub fn builder(
        source: BinarySource,
        path: PathBuf,
        format: BinaryFormat,
        architecture: Architecture,
        endianness: Endianness,
        entry_point: Option<u64>,
        platform: Option<Platform>,
        slice: SliceInfo,
        segments: Vec<Segment>,
        sections: Vec<Section>,
        symbols: Vec<Symbol>,
        imports: Vec<Import>,
        relocations: Vec<Relocation>,
        objc: ObjcMetadata,
        dyld: DyldMetadata,
        data: Arc<[u8]>,
    ) -> BinaryImageBuilder {
        BinaryImageBuilder {
            source,
            path,
            format,
            architecture,
            endianness,
            entry_point,
            platform,
            slice,
            available_slices: Vec::new(),
            segments,
            sections,
            symbols,
            imports,
            relocations,
            objc,
            dyld,
            data,
            diagnostics: Vec::new(),
        }
    }

    pub fn source_path(&self) -> Option<&Path> {
        self.source.file_path()
    }

    pub fn source(&self) -> &BinarySource {
        &self.source
    }

    pub fn path(&self) -> &Path {
        self.path.as_path()
    }

    pub fn format(&self) -> BinaryFormat {
        self.format
    }

    pub fn architecture(&self) -> Architecture {
        self.architecture
    }

    pub fn endianness(&self) -> Endianness {
        self.endianness
    }

    pub fn entry_point(&self) -> Option<u64> {
        self.entry_point
    }

    pub fn platform(&self) -> Option<&Platform> {
        self.platform.as_ref()
    }

    pub fn source_label(&self) -> Option<&str> {
        self.source.memory_label()
    }

    pub fn platform_raw_identifier(&self) -> Option<&str> {
        self.platform.as_ref().and_then(Platform::raw_identifier)
    }

    pub fn selected_slice(&self) -> &SliceInfo {
        &self.slice
    }

    pub fn available_slices(&self) -> &[SliceDescriptor] {
        &self.available_slices
    }

    pub fn selected_slice_descriptor(&self) -> Option<&SliceDescriptor> {
        self.available_slices
            .iter()
            .find(|descriptor| descriptor.selected)
    }

    pub fn with_available_slices(mut self, available_slices: Vec<SliceDescriptor>) -> Self {
        self.available_slices = available_slices;
        self
    }

    /// What the loader skipped and why. Empty for a file whose optional
    /// tables were all read.
    pub fn diagnostics(&self) -> &[LoadDiagnostic] {
        &self.diagnostics
    }

    pub fn with_diagnostics(mut self, diagnostics: Vec<LoadDiagnostic>) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    pub fn data_len(&self) -> usize {
        self.data.len()
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    pub fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    pub fn imports(&self) -> &[Import] {
        &self.imports
    }

    pub fn relocations(&self) -> &[Relocation] {
        &self.relocations
    }

    pub fn objc(&self) -> &ObjcMetadata {
        &self.objc
    }

    pub fn dyld(&self) -> &DyldMetadata {
        &self.dyld
    }

    pub fn read_c_string_at_address(&self, address: u64, max_len: usize) -> Option<String> {
        let section = self.containing_section(address)?;
        let readable_end = section
            .address
            .checked_add(section.size.min(section.file_size))?;
        let remaining = usize::try_from(readable_end.saturating_sub(address)).unwrap_or(usize::MAX);
        let window = max_len.min(remaining);
        let (section, data) = self.bytes_for_virtual_range(address, window)?;
        if !section.kind.to_ascii_lowercase().contains("string")
            && !section.name.contains("cstring")
            && !section.name.contains("objc")
        {
            return None;
        }
        // A string cut off by `max_len` is truncated; one cut off by the
        // section end has no terminator and is not a C string.
        let length = match data.iter().position(|byte| *byte == 0) {
            Some(length) => length,
            None if window == max_len => data.len(),
            None => return None,
        };
        if length == 0 {
            return None;
        }
        // A string cut off by `max_len` can end inside a character:
        // the whole characters before the cut are its text.
        crate::reader_string_cut(&data[..length], length == data.len()).map(str::to_string)
    }

    pub fn objc_selector_ref_at_address(&self, address: u64) -> Option<&ObjcPointerRef> {
        self.objc.pointer_refs.iter().find(|entry| {
            entry.kind == ObjcPointerKind::SelRef
                && (entry.table_address == address || entry.resolved_address == Some(address))
        })
    }

    pub fn objc_selector_name_at_address(&self, address: u64) -> Option<&str> {
        self.objc_selector_ref_at_address(address)
            .and_then(|entry| entry.resolved_name.as_deref())
    }

    pub fn objc_class_ref_at_address(&self, address: u64) -> Option<&ObjcPointerRef> {
        self.objc.pointer_refs.iter().find(|entry| {
            matches!(
                entry.kind,
                ObjcPointerKind::ClassRef | ObjcPointerKind::ClassList
            ) && (entry.table_address == address || entry.resolved_address == Some(address))
        })
    }

    pub fn objc_class_name_at_address(&self, address: u64) -> Option<&str> {
        self.objc
            .classes
            .iter()
            .find(|record| {
                record.class_pointer == address || record.metaclass_pointer == Some(address)
            })
            .and_then(|record| record.name.as_deref())
            .or_else(|| {
                self.objc_class_ref_at_address(address)
                    .and_then(|entry| entry.resolved_name.as_deref())
            })
    }

    pub fn objc_imported_class_name_at_address(&self, address: u64) -> Option<&str> {
        self.objc_imported_class_binding_at_address(address)
            .and_then(|binding| objc_imported_class_name_from_symbol(&binding.name))
    }

    pub fn objc_imported_class_binding_at_address(
        &self,
        address: u64,
    ) -> Option<&ImportBindingRecord> {
        self.dyld
            .bindings_at_address(address)
            .find(|binding| objc_imported_class_name_from_symbol(&binding.name).is_some())
    }

    pub fn objc_method_list_owner_at_address(&self, address: u64) -> Option<&str> {
        self.objc
            .classes
            .iter()
            .find(|record| {
                record.method_list_pointer == Some(address)
                    || record.protocol_list_pointer == Some(address)
                    || record.property_list_pointer == Some(address)
                    || record.ivar_list_pointer == Some(address)
            })
            .and_then(|record| record.name.as_deref())
    }

    pub fn section_by_short_name(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|section| section.name == name)
    }

    pub fn section_by_full_name(&self, name: &str) -> Option<&Section> {
        self.sections
            .iter()
            .find(|section| section.full_name() == name)
    }

    pub fn symbol_by_name_exact(&self, name: &str) -> Option<&Symbol> {
        self.symbols.iter().find(|symbol| symbol.name == name)
    }

    /// The complete bytes the image was loaded from. For a universal
    /// binary this is the whole file, not only the selected slice.
    pub fn file_bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn slice_bytes(&self) -> &[u8] {
        self.try_slice_bytes().unwrap_or(&[])
    }

    pub fn try_slice_bytes(&self) -> Option<&[u8]> {
        let start = usize::try_from(self.slice.offset).ok()?;
        let size = usize::try_from(self.slice.size).ok()?;
        let end = start.checked_add(size)?;
        self.data.get(start..end)
    }

    pub fn bytes_for_file_range(&self, file_offset: u64, size: u64) -> Option<&[u8]> {
        let absolute_start = self.slice.offset.checked_add(file_offset)?;
        let absolute_end = absolute_start.checked_add(size)?;
        let start = usize::try_from(absolute_start).ok()?;
        let end = usize::try_from(absolute_end).ok()?;
        self.data.get(start..end)
    }

    pub fn bytes_for_section(&self, section: &Section) -> Option<&[u8]> {
        let offset = section.file_offset?;
        self.bytes_for_file_range(offset, section.file_size)
    }

    pub fn section_by_name(&self, name: &str) -> Option<&Section> {
        self.section_by_short_name(name)
            .or_else(|| self.section_by_full_name(name))
            .or_else(|| self.section_by_full_name(&format!("__TEXT:{name}")))
    }

    pub fn symbol_by_name(&self, name: &str) -> Option<&Symbol> {
        self.symbol_by_name_exact(name)
    }

    pub fn section_name_index(&self) -> BTreeMap<String, Vec<usize>> {
        self.section_name_index_cached().clone()
    }

    pub fn symbol_name_index(&self) -> BTreeMap<String, Vec<usize>> {
        self.symbol_name_index_cached().clone()
    }

    pub fn import_name_index(&self) -> BTreeMap<String, Vec<usize>> {
        self.import_name_index_cached().clone()
    }

    pub fn relocation_address_index(&self) -> BTreeMap<u64, Vec<usize>> {
        self.relocation_address_index_cached().clone()
    }

    pub fn section_name_index_cached(&self) -> &BTreeMap<String, Vec<usize>> {
        self.section_name_index_cache
            .get_or_init(|| Self::build_section_name_index(&self.sections))
    }

    pub fn symbol_name_index_cached(&self) -> &BTreeMap<String, Vec<usize>> {
        self.symbol_name_index_cache
            .get_or_init(|| Self::build_symbol_name_index(&self.symbols))
    }

    pub fn import_name_index_cached(&self) -> &BTreeMap<String, Vec<usize>> {
        self.import_name_index_cache
            .get_or_init(|| Self::build_import_name_index(&self.imports))
    }

    pub fn relocation_address_index_cached(&self) -> &BTreeMap<u64, Vec<usize>> {
        self.relocation_address_index_cache
            .get_or_init(|| Self::build_relocation_address_index(&self.relocations))
    }

    pub fn containing_section(&self, address: u64) -> Option<&Section> {
        self.sections.iter().find(|section| {
            let range = section.address..section.address.saturating_add(section.size);
            range.contains(&address)
        })
    }

    pub fn bytes_for_virtual_range(&self, address: u64, size: usize) -> Option<(&Section, &[u8])> {
        let section = self.containing_section(address)?;
        let file_offset = section.file_offset?;
        let readable_size = section.size.min(section.file_size);
        let section_end = section.address.checked_add(readable_size)?;
        let size_u64 = u64::try_from(size).ok()?;
        if address.checked_add(size_u64)? > section_end {
            return None;
        }
        let section_offset = address.checked_sub(section.address)?;
        let data = self.bytes_for_file_range(file_offset.checked_add(section_offset)?, size_u64)?;
        Some((section, data))
    }

    pub fn virtual_range_for_section(&self, section: &Section) -> Range<u64> {
        section.address..section.address.saturating_add(section.size)
    }

    pub fn file_backed_virtual_range_for_section(&self, section: &Section) -> Range<u64> {
        let mapped_size = section.size.min(section.file_size);
        section.address..section.address.saturating_add(mapped_size)
    }

    pub fn effective_instruction_limit(&self, request: &DisassemblyRequest) -> Option<usize> {
        self.effective_instruction_limit_v2(&request.to_v2())
    }

    pub fn effective_instruction_limit_v2(&self, request: &DisassemblyRequestV2) -> Option<usize> {
        effective_instruction_limit_v2(request)
    }

    fn build_section_name_index(sections: &[Section]) -> BTreeMap<String, Vec<usize>> {
        let mut index = BTreeMap::<String, Vec<usize>>::new();
        for (position, section) in sections.iter().enumerate() {
            index
                .entry(section.name.clone())
                .or_default()
                .push(position);
            index.entry(section.full_name()).or_default().push(position);
        }
        index
    }

    fn build_symbol_name_index(symbols: &[Symbol]) -> BTreeMap<String, Vec<usize>> {
        let mut index = BTreeMap::<String, Vec<usize>>::new();
        for (position, symbol) in symbols.iter().enumerate() {
            index.entry(symbol.name.clone()).or_default().push(position);
        }
        index
    }

    fn build_import_name_index(imports: &[Import]) -> BTreeMap<String, Vec<usize>> {
        let mut index = BTreeMap::<String, Vec<usize>>::new();
        for (position, import) in imports.iter().enumerate() {
            index
                .entry(format!("{}:{}", import.dylib, import.name))
                .or_default()
                .push(position);
        }
        index
    }

    fn build_relocation_address_index(relocations: &[Relocation]) -> BTreeMap<u64, Vec<usize>> {
        let mut index = BTreeMap::<u64, Vec<usize>>::new();
        for (position, relocation) in relocations.iter().enumerate() {
            index.entry(relocation.address).or_default().push(position);
        }
        index
    }
}

fn objc_imported_class_name_from_symbol(symbol: &str) -> Option<&str> {
    symbol
        .strip_prefix("_OBJC_CLASS_$_")
        .or_else(|| symbol.strip_prefix("_OBJC_METACLASS_$_"))
}

impl BinaryImageBuilder {
    pub fn with_diagnostics(mut self, diagnostics: Vec<LoadDiagnostic>) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    pub fn with_available_slices(mut self, available_slices: Vec<SliceDescriptor>) -> Self {
        self.available_slices = available_slices;
        self
    }

    pub fn build(self) -> Result<BinaryImage, BinaryImageValidationError> {
        let available_slices = if self.available_slices.is_empty() {
            vec![SliceDescriptor::from_selected_slice(
                &self.slice,
                self.architecture,
            )]
        } else {
            self.available_slices
        };
        if available_slices.is_empty() {
            return Err(BinaryImageValidationError::MissingAvailableSlices);
        }

        let mut selected_iter = available_slices
            .iter()
            .filter(|descriptor| descriptor.selected);
        let Some(selected) = selected_iter.next() else {
            return Err(BinaryImageValidationError::MissingSelectedSlice);
        };
        if selected_iter.next().is_some() {
            return Err(BinaryImageValidationError::MultipleSelectedSlices);
        }
        if selected.offset != self.slice.offset
            || selected.size != self.slice.size
            || selected.cpu_subtype != self.slice.cpu_subtype
            || selected.is_universal != self.slice.is_universal
            || selected.architecture != self.architecture
        {
            return Err(BinaryImageValidationError::SelectedSliceMismatch);
        }

        Ok(BinaryImage {
            source: self.source,
            path: self.path,
            format: self.format,
            architecture: self.architecture,
            endianness: self.endianness,
            entry_point: self.entry_point,
            platform: self.platform,
            slice: self.slice,
            available_slices,
            segments: self.segments,
            sections: self.sections,
            symbols: self.symbols,
            imports: self.imports,
            relocations: self.relocations,
            objc: self.objc,
            dyld: self.dyld,
            data: self.data,
            diagnostics: self.diagnostics,
            section_name_index_cache: OnceLock::new(),
            symbol_name_index_cache: OnceLock::new(),
            import_name_index_cache: OnceLock::new(),
            relocation_address_index_cache: OnceLock::new(),
        })
    }
}

fn normalize_identifier(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}
