// This source file is part of the Swift.org open source project
//
// Copyright (c) 2014 - 2017 Apple Inc. and the Swift project authors (DemangleNodes.def)
// Copyright (c) 2014 - 2019 Apple Inc. and the Swift project authors (Demangle.h)
// Licensed under Apache License v2.0 with Runtime Library Exception
//
// See https://swift.org/LICENSE.txt for license information
// See https://swift.org/CONTRIBUTORS.txt for the list of Swift project authors
//
// This file is a Rust port of upstream files. It is changed from upstream
// for damsel-disasm. See THIRD_PARTY_NOTICES.md at the repository root and
// LICENSE-SWIFT.txt in this directory.

//! Node kinds and the arena tree (port of `Node` in the Swift demangler).
//!
//! Derived from the Swift project's demangler (lib/Demangling, include/swift/Demangling),
//! Apache License 2.0 with Runtime Library Exception; see LICENSE-SWIFT.txt.
//! Copyright (c) 2014 - 2017 Apple Inc. and the Swift project authors (DemangleNodes.def)
//! Copyright (c) 2014 - 2019 Apple Inc. and the Swift project authors (Demangle.h)

use super::Stop;

macro_rules! node_kinds {
    ($($name:ident),* $(,)?) => {
        /// Every node kind of `DemangleNodes.def`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[allow(dead_code, clippy::enum_variant_names)]
        pub(crate) enum Kind {
            $($name),*
        }

        impl Kind {
            /// The kind's name as the Swift project's node dumper spells it.
            pub(crate) fn name(self) -> &'static str {
                match self {
                    $(Kind::$name => stringify!($name)),*
                }
            }
        }
    };
}

node_kinds! {
    Allocator,
    AnonymousContext,
    AnyProtocolConformanceList,
    ArgumentTuple,
    AssociatedType,
    AssociatedTypeRef,
    AssociatedTypeMetadataAccessor,
    DefaultAssociatedTypeMetadataAccessor,
    AccessorAttachedMacroExpansion,
    AssociatedTypeWitnessTableAccessor,
    BaseWitnessTableAccessor,
    AutoClosureType,
    BodyAttachedMacroExpansion,
    BoundGenericClass,
    BoundGenericEnum,
    BoundGenericStructure,
    BoundGenericProtocol,
    BoundGenericOtherNominalType,
    BoundGenericTypeAlias,
    BoundGenericFunction,
    BuiltinTypeName,
    BuiltinTupleType,
    CFunctionPointer,
    ClangType,
    Class,
    ClassMetadataBaseOffset,
    ConcreteProtocolConformance,
    PackProtocolConformance,
    ConformanceAttachedMacroExpansion,
    Constructor,
    CoroutineContinuationPrototype,
    Deallocator,
    DeclContext,
    DefaultArgumentInitializer,
    DependentAssociatedConformance,
    DependentAssociatedTypeRef,
    DependentGenericConformanceRequirement,
    DependentGenericParamCount,
    DependentGenericParamType,
    DependentGenericSameTypeRequirement,
    DependentGenericSameShapeRequirement,
    DependentGenericLayoutRequirement,
    DependentGenericParamPackMarker,
    DependentGenericSignature,
    DependentGenericType,
    DependentMemberType,
    DependentPseudogenericSignature,
    DependentProtocolConformanceRoot,
    DependentProtocolConformanceInherited,
    DependentProtocolConformanceAssociated,
    Destructor,
    DidSet,
    Directness,
    DistributedThunk,
    DistributedAccessor,
    DynamicAttribute,
    DirectMethodReferenceAttribute,
    DynamicSelf,
    DynamicallyReplaceableFunctionImpl,
    DynamicallyReplaceableFunctionKey,
    DynamicallyReplaceableFunctionVar,
    Enum,
    EnumCase,
    ErrorType,
    EscapingAutoClosureType,
    NoEscapeFunctionType,
    ConcurrentFunctionType,
    GlobalActorFunctionType,
    DifferentiableFunctionType,
    ExistentialMetatype,
    ExplicitClosure,
    Extension,
    ExtensionAttachedMacroExpansion,
    FieldOffset,
    FreestandingMacroExpansion,
    FullTypeMetadata,
    Function,
    FunctionSignatureSpecialization,
    FunctionSignatureSpecializationParam,
    FunctionSignatureSpecializationReturn,
    FunctionSignatureSpecializationParamKind,
    FunctionSignatureSpecializationParamPayload,
    FunctionType,
    ConstrainedExistential,
    ConstrainedExistentialRequirementList,
    ConstrainedExistentialSelf,
    GenericPartialSpecialization,
    GenericPartialSpecializationNotReAbstracted,
    GenericProtocolWitnessTable,
    GenericProtocolWitnessTableInstantiationFunction,
    ResilientProtocolWitnessTable,
    GenericSpecialization,
    GenericSpecializationNotReAbstracted,
    GenericSpecializationInResilienceDomain,
    GenericSpecializationParam,
    GenericSpecializationPrespecialized,
    InlinedGenericFunction,
    GenericTypeMetadataPattern,
    Getter,
    Global,
    GlobalGetter,
    Identifier,
    Index,
    IVarInitializer,
    IVarDestroyer,
    ImplEscaping,
    ImplConvention,
    ImplDifferentiabilityKind,
    ImplErasedIsolation,
    ImplSendingResult,
    ImplParameterResultDifferentiability,
    ImplParameterSending,
    ImplFunctionAttribute,
    ImplFunctionConvention,
    ImplFunctionConventionName,
    ImplFunctionType,
    ImplInvocationSubstitutions,
    ImplicitClosure,
    ImplParameter,
    ImplPatternSubstitutions,
    ImplResult,
    ImplYield,
    ImplErrorResult,
    InOut,
    InfixOperator,
    Initializer,
    InitAccessor,
    Isolated,
    Sending,
    IsolatedAnyFunctionType,
    SendingResultFunctionType,
    KeyPathGetterThunkHelper,
    KeyPathSetterThunkHelper,
    KeyPathEqualsThunkHelper,
    KeyPathHashThunkHelper,
    LazyProtocolWitnessTableAccessor,
    LazyProtocolWitnessTableCacheVariable,
    LocalDeclName,
    Macro,
    MacroExpansionLoc,
    MacroExpansionUniqueName,
    MaterializeForSet,
    MemberAttachedMacroExpansion,
    MemberAttributeAttachedMacroExpansion,
    MergedFunction,
    Metatype,
    MetatypeRepresentation,
    Metaclass,
    MethodLookupFunction,
    ObjCMetadataUpdateFunction,
    ObjCResilientClassStub,
    FullObjCResilientClassStub,
    ModifyAccessor,
    Module,
    NativeOwningAddressor,
    NativeOwningMutableAddressor,
    NativePinningAddressor,
    NativePinningMutableAddressor,
    NominalTypeDescriptor,
    NominalTypeDescriptorRecord,
    NonObjCAttribute,
    Number,
    ObjCAsyncCompletionHandlerImpl,
    PredefinedObjCAsyncCompletionHandlerImpl,
    ObjCAttribute,
    ObjCBlock,
    EscapingObjCBlock,
    OtherNominalType,
    OwningAddressor,
    OwningMutableAddressor,
    PartialApplyForwarder,
    PartialApplyObjCForwarder,
    PeerAttachedMacroExpansion,
    PostfixOperator,
    PreambleAttachedMacroExpansion,
    PrefixOperator,
    PrivateDeclName,
    PropertyDescriptor,
    PropertyWrapperBackingInitializer,
    PropertyWrapperInitFromProjectedValue,
    Protocol,
    ProtocolSymbolicReference,
    ProtocolConformance,
    ProtocolConformanceRefInTypeModule,
    ProtocolConformanceRefInProtocolModule,
    ProtocolConformanceRefInOtherModule,
    ProtocolDescriptor,
    ProtocolDescriptorRecord,
    ProtocolConformanceDescriptor,
    ProtocolConformanceDescriptorRecord,
    ProtocolList,
    ProtocolListWithClass,
    ProtocolListWithAnyObject,
    ProtocolSelfConformanceDescriptor,
    ProtocolSelfConformanceWitness,
    ProtocolSelfConformanceWitnessTable,
    ProtocolWitness,
    ProtocolWitnessTable,
    ProtocolWitnessTableAccessor,
    ProtocolWitnessTablePattern,
    ReabstractionThunk,
    ReabstractionThunkHelper,
    ReabstractionThunkHelperWithSelf,
    ReabstractionThunkHelperWithGlobalActor,
    ReadAccessor,
    RelatedEntityDeclName,
    RetroactiveConformance,
    ReturnType,
    Shared,
    Owned,
    SILBoxType,
    SILBoxTypeWithLayout,
    SILBoxLayout,
    SILBoxMutableField,
    SILBoxImmutableField,
    Setter,
    SpecializationPassID,
    IsSerialized,
    Static,
    Structure,
    Subscript,
    Suffix,
    ThinFunctionType,
    Tuple,
    TupleElement,
    TupleElementName,
    Pack,
    SILPackDirect,
    SILPackIndirect,
    PackExpansion,
    PackElement,
    PackElementLevel,
    Type,
    TypeSymbolicReference,
    TypeAlias,
    TypeList,
    TypeMangling,
    TypeMetadata,
    TypeMetadataAccessFunction,
    TypeMetadataCompletionFunction,
    TypeMetadataInstantiationCache,
    TypeMetadataInstantiationFunction,
    TypeMetadataSingletonInitializationCache,
    TypeMetadataDemanglingCache,
    TypeMetadataLazyCache,
    UncurriedFunctionType,
    UnknownIndex,
    Weak,
    Unowned,
    Unmanaged,
    UnsafeAddressor,
    UnsafeMutableAddressor,
    ValueWitness,
    ValueWitnessTable,
    Variable,
    VTableThunk,
    VTableAttribute,
    WillSet,
    ReflectionMetadataBuiltinDescriptor,
    ReflectionMetadataFieldDescriptor,
    ReflectionMetadataAssocTypeDescriptor,
    ReflectionMetadataSuperclassDescriptor,
    GenericTypeParamDecl,
    CurryThunk,
    DispatchThunk,
    MethodDescriptor,
    ProtocolRequirementsBaseDescriptor,
    AssociatedConformanceDescriptor,
    DefaultAssociatedConformanceAccessor,
    BaseConformanceDescriptor,
    AssociatedTypeDescriptor,
    AsyncAnnotation,
    ThrowsAnnotation,
    TypedThrowsAnnotation,
    EmptyList,
    FirstElementMarker,
    VariadicMarker,
    OutlinedBridgedMethod,
    OutlinedCopy,
    OutlinedConsume,
    OutlinedRetain,
    OutlinedRelease,
    OutlinedInitializeWithTake,
    OutlinedInitializeWithCopy,
    OutlinedAssignWithTake,
    OutlinedAssignWithCopy,
    OutlinedDestroy,
    OutlinedVariable,
    OutlinedReadOnlyObject,
    AssocTypePath,
    LabelList,
    ModuleDescriptor,
    ExtensionDescriptor,
    AnonymousDescriptor,
    AssociatedTypeGenericParamRef,
    SugaredOptional,
    SugaredArray,
    SugaredDictionary,
    SugaredParen,
    AccessorFunctionReference,
    OpaqueType,
    OpaqueTypeDescriptorSymbolicReference,
    OpaqueTypeDescriptor,
    OpaqueTypeDescriptorRecord,
    OpaqueTypeDescriptorAccessor,
    OpaqueTypeDescriptorAccessorImpl,
    OpaqueTypeDescriptorAccessorKey,
    OpaqueTypeDescriptorAccessorVar,
    OpaqueReturnType,
    OpaqueReturnTypeOf,
    CanonicalSpecializedGenericMetaclass,
    CanonicalSpecializedGenericTypeMetadataAccessFunction,
    MetadataInstantiationCache,
    NoncanonicalSpecializedGenericTypeMetadata,
    NoncanonicalSpecializedGenericTypeMetadataCache,
    GlobalVariableOnceFunction,
    GlobalVariableOnceToken,
    GlobalVariableOnceDeclList,
    CanonicalPrespecializedGenericTypeCachingOnceToken,
    AsyncFunctionPointer,
    AutoDiffFunction,
    AutoDiffFunctionKind,
    AutoDiffSelfReorderingReabstractionThunk,
    AutoDiffSubsetParametersThunk,
    AutoDiffDerivativeVTableThunk,
    DifferentiabilityWitness,
    NoDerivative,
    IndexSubset,
    AsyncAwaitResumePartialFunction,
    AsyncSuspendResumePartialFunction,
    AccessibleFunctionRecord,
    CompileTimeConst,
    BackDeploymentThunk,
    BackDeploymentFallback,
    ExtendedExistentialTypeShape,
    Uniquable,
    UniqueExtendedExistentialTypeShapeSymbolicReference,
    NonUniqueExtendedExistentialTypeShapeSymbolicReference,
    SymbolicExtendedExistentialType,
    MetatypeParamsRemoved,
    HasSymbolQuery,
    OpaqueReturnTypeIndex,
    OpaqueReturnTypeParent,
    OutlinedEnumTagStore,
    OutlinedEnumProjectDataForLoad,
    OutlinedEnumGetTag,
    AsyncRemoved,
    ObjectiveCProtocolSymbolicReference,
    ParamLifetimeDependence,
    SelfLifetimeDependence,
    OutlinedInitializeWithCopyNoValueWitness,
    OutlinedAssignWithTakeNoValueWitness,
    OutlinedAssignWithCopyNoValueWitness,
    OutlinedDestroyNoValueWitness,
    DependentGenericInverseConformanceRequirement,
}

impl Kind {
    /// `isContext` of the Swift demangler: the kinds declared `CONTEXT_NODE`, plus
    /// `BuiltinTupleType`.
    pub(crate) fn is_context(self) -> bool {
        matches!(
            self,
            Kind::BuiltinTupleType
                | Kind::Allocator
                | Kind::AnonymousContext
                | Kind::Class
                | Kind::Constructor
                | Kind::Deallocator
                | Kind::DefaultArgumentInitializer
                | Kind::Destructor
                | Kind::DidSet
                | Kind::Enum
                | Kind::ExplicitClosure
                | Kind::Extension
                | Kind::Function
                | Kind::Getter
                | Kind::GlobalGetter
                | Kind::IVarInitializer
                | Kind::IVarDestroyer
                | Kind::ImplicitClosure
                | Kind::Initializer
                | Kind::InitAccessor
                | Kind::MaterializeForSet
                | Kind::ModifyAccessor
                | Kind::Module
                | Kind::NativeOwningAddressor
                | Kind::NativeOwningMutableAddressor
                | Kind::NativePinningAddressor
                | Kind::NativePinningMutableAddressor
                | Kind::OtherNominalType
                | Kind::OwningAddressor
                | Kind::OwningMutableAddressor
                | Kind::PropertyWrapperBackingInitializer
                | Kind::PropertyWrapperInitFromProjectedValue
                | Kind::Protocol
                | Kind::ProtocolSymbolicReference
                | Kind::ReadAccessor
                | Kind::Setter
                | Kind::Static
                | Kind::Structure
                | Kind::Subscript
                | Kind::TypeSymbolicReference
                | Kind::TypeAlias
                | Kind::UnsafeAddressor
                | Kind::UnsafeMutableAddressor
                | Kind::Variable
                | Kind::WillSet
                | Kind::OpaqueReturnTypeOf
                | Kind::AutoDiffFunction
        )
    }
}

/// A node of the arena. Nodes are shared: the same id may be a child of several
/// parents, as pointers are in the Swift demangler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Id(pub(crate) u32);

/// What a node carries besides its children (a node has one or the other).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Payload {
    None,
    Text(String),
    Index(u64),
}

#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub(crate) kind: Kind,
    pub(crate) payload: Payload,
    pub(crate) children: Vec<Id>,
}

/// The node arena.
#[derive(Default)]
pub(crate) struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    /// Appends a node. The caller charges the step budget.
    ///
    /// This is the one place where a node is made, so it is where the text cap
    /// holds: a text over `MAX_TEXT_BYTES` is `Stop::Output`.
    pub(crate) fn push(&mut self, kind: Kind, payload: Payload) -> Result<Id, Stop> {
        if let Payload::Text(text) = &payload
            && text.len() > super::MAX_TEXT_BYTES
        {
            return Err(Stop::Output);
        }
        let id = u32::try_from(self.nodes.len()).map_err(|_| Stop::Steps)?;
        self.nodes.push(Node {
            kind,
            payload,
            children: Vec::new(),
        });
        Ok(Id(id))
    }

    pub(crate) fn node(&self, id: Id) -> Result<&Node, Stop> {
        self.nodes.get(id.0 as usize).ok_or(Stop::Malformed)
    }

    fn node_mut(&mut self, id: Id) -> Result<&mut Node, Stop> {
        self.nodes.get_mut(id.0 as usize).ok_or(Stop::Malformed)
    }

    pub(crate) fn kind(&self, id: Id) -> Result<Kind, Stop> {
        Ok(self.node(id)?.kind)
    }

    pub(crate) fn num_children(&self, id: Id) -> Result<usize, Stop> {
        Ok(self.node(id)?.children.len())
    }

    /// `getChild`: `None` when the index is out of range.
    pub(crate) fn child(&self, id: Id, index: usize) -> Result<Option<Id>, Stop> {
        Ok(self.node(id)?.children.get(index).copied())
    }

    /// A child that the Swift code dereferences without a check: a missing
    /// child is an error here.
    pub(crate) fn child_req(&self, id: Id, index: usize) -> Result<Id, Stop> {
        self.child(id, index)?.ok_or(Stop::Malformed)
    }

    pub(crate) fn first_child(&self, id: Id) -> Result<Option<Id>, Stop> {
        self.child(id, 0)
    }

    pub(crate) fn first_child_req(&self, id: Id) -> Result<Id, Stop> {
        self.child_req(id, 0)
    }

    pub(crate) fn last_child(&self, id: Id) -> Result<Option<Id>, Stop> {
        Ok(self.node(id)?.children.last().copied())
    }

    pub(crate) fn has_children(&self, id: Id) -> Result<bool, Stop> {
        Ok(!self.node(id)?.children.is_empty())
    }

    pub(crate) fn has_text(&self, id: Id) -> Result<bool, Stop> {
        Ok(matches!(self.node(id)?.payload, Payload::Text(_)))
    }

    pub(crate) fn has_index(&self, id: Id) -> Result<bool, Stop> {
        Ok(matches!(self.node(id)?.payload, Payload::Index(_)))
    }

    /// `getText`; asserts `hasText()` in the Swift code.
    pub(crate) fn text(&self, id: Id) -> Result<&str, Stop> {
        match &self.node(id)?.payload {
            Payload::Text(text) => Ok(text),
            _ => Err(Stop::Malformed),
        }
    }

    /// `getIndex`; asserts `hasIndex()` in the Swift code.
    pub(crate) fn index(&self, id: Id) -> Result<u64, Stop> {
        match &self.node(id)?.payload {
            Payload::Index(index) => Ok(*index),
            _ => Err(Stop::Malformed),
        }
    }

    /// `Node::addChild`: only a node without text or index takes children.
    pub(crate) fn add_child(&mut self, parent: Id, child: Id) -> Result<(), Stop> {
        // The child must exist.
        self.node(child)?;
        let node = self.node_mut(parent)?;
        if !matches!(node.payload, Payload::None) {
            return Err(Stop::Malformed);
        }
        node.children.push(child);
        Ok(())
    }

    /// `reverseChildren(StartingAt)`.
    pub(crate) fn reverse_children(&mut self, parent: Id, starting_at: usize) -> Result<(), Stop> {
        let node = self.node_mut(parent)?;
        match node.children.get_mut(starting_at..) {
            Some(tail) => {
                tail.reverse();
                Ok(())
            }
            None => Err(Stop::Malformed),
        }
    }

    /// Debug dump in the format of the Swift node dumper, for tests and tooling.
    #[allow(dead_code)]
    pub(crate) fn dump(&self, root: Id) -> String {
        let mut out = String::new();
        let mut stack = vec![(root, 0usize)];
        while let Some((id, indent)) = stack.pop() {
            let Ok(node) = self.node(id) else { continue };
            for _ in 0..indent {
                out.push_str("  ");
            }
            out.push_str("kind=");
            out.push_str(node.kind.name());
            match &node.payload {
                Payload::Text(text) => out.push_str(&format!(", text=\"{text}\"")),
                Payload::Index(index) => out.push_str(&format!(", index={index}")),
                Payload::None => {}
            }
            out.push('\n');
            for child in node.children.iter().rev() {
                stack.push((*child, indent.saturating_add(1)));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_payload_over_4096_bytes_is_refused_when_the_node_is_made() {
        let mut tree = Tree::default();
        let at_cap = tree.push(Kind::Identifier, Payload::Text("a".repeat(4096)));
        assert!(at_cap.is_ok());
        let over = tree.push(Kind::Identifier, Payload::Text("a".repeat(4097)));
        assert_eq!(over.err(), Some(Stop::Output));
    }
}
