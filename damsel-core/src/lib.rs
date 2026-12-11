mod decode;
mod model;
mod semantics;
mod text;

pub use decode::DecodeError;
pub use decode::{decode_aarch64_v2, decode_x86_64, decode_x86_64_with_limit};
pub use semantics::ControlFlowClass;
pub use text::{escape_string_line, is_reader_string, reader_string, reader_string_cut};
pub use semantics::arm64 as semantics_arm64;
pub use semantics::x86_64 as semantics_x86_64;
pub use decode::decode_aarch64_with_limit;
pub use model::{
    Annotation, Architecture, BasicBlock, BasicBlockTerminatorKind, BasicBlockTerminatorKindCounts,
    BinaryFormat, BinaryImage, BinaryImageBuilder, BinaryImageValidationError, BinarySource,
    CacheDependentRecord, CacheImageDependencyRecord, CacheImageId, CacheImageRecord,
    CacheLookupResult, CacheMappingContext, CacheReexportRecord, CacheSymbolImporterRecord,
    CacheSymbolProviderKind, CacheSymbolProviderRecord, CacheSymbolSource, CapabilityStatus,
    CompatibilityCapability, CompatibilityCapabilityExpectation, CompatibilityCapabilityPolicy,
    CompatibilityCapabilityRole, CompatibilityHostClass, CompatibilityHostRule, CompatibilityIssue,
    CompatibilityPolicy, CompatibilityToolRequirement, CompatibilityVerificationScenario,
    ControlFlowEdge, ControlFlowEdgeKind, ControlFlowEdgeKindCounts, DecodedInstruction,
    DisassemblyAnalysis, DisassemblyCacheLinkSummary, DisassemblyCacheLinkUse,
    DisassemblyImportSummary, DisassemblyImportUse, DisassemblyIndirectControlSummary,
    DisassemblyIndirectUse, DisassemblyJumpTableSummary, DisassemblyJumpTableUse, DisassemblyLimit,
    DisassemblyMetrics, DisassemblyObjcReferenceKind, DisassemblyObjcReferenceSummary,
    DisassemblyObjcUse, DisassemblyOptions, DisassemblyOverview, DisassemblyRecoveredValueSummary,
    DisassemblyRecoveredValueUse, DisassemblyRequest, DisassemblyRequestV2, DisassemblyResult,
    DisassemblyResultV2, DisassemblyStopReason, DisassemblySummary, DisassemblyTarget,
    DisassemblyTargetSummary, DisassemblyTargetUse, DyldMetadata, Endianness, ExportFlagName,
    ExportFlags, ExportKind, ExportRecord, ExportedSymbol, HostArchitecture, HostPlatform, Import,
    ImportBindingKind, ImportBindingRecord, ImportBindingSource, IndirectTargetReason,
    LoadDiagnostic, LoadTable,
    ObjcCategoryRecord, ObjcCategoryRecordSource, ObjcClassRecord, ObjcIvarRecord, ObjcMetadata,
    ObjcMethodOwnerKind, ObjcMethodRecord, ObjcNameSource, ObjcPointerKind, ObjcPointerRef,
    ObjcPropertyRecord, ObjcProtocolRecord, ObjcSelectorSource, Operand, Platform,
    ProjectedBinaryImage, ProjectedImageProvenance, RecoveredValue, RecoveredValueKind,
    RecoveredValueSource, Reference, Relocation, RelocationEncodingId, RelocationKindId,
    UNAPPLIED_RELOCATION,
    RelocationTargetKind, Section, SectionKind, Segment, SharedCache, SharedCacheBuilder,
    SharedCacheHeader, SharedCacheMapping, SharedCacheMember, SharedCacheMemberRole,
    SharedCacheSource, SharedCacheValidationError, SliceDescriptor, SliceInfo, StubEntry,
    StubHelperEntry, StubKind, Symbol, SymbolKind, SymbolicationMatch, TableSlotEncoding,
};

pub fn decode_aarch64(
    bytes: &[u8],
    start_address: u64,
    max_instructions: Option<usize>,
) -> Result<Vec<DecodedInstruction>, DecodeError> {
    decode::decode_aarch64(bytes, start_address, max_instructions)
}
