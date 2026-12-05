// This source file is part of the Swift.org open source project
//
// Copyright (c) 2014 - 2017 Apple Inc. and the Swift project authors
// Licensed under Apache License v2.0 with Runtime Library Exception
//
// See https://swift.org/LICENSE.txt for license information
// See https://swift.org/CONTRIBUTORS.txt for the list of Swift project authors
//
// This file is a Rust port of an upstream file. It is changed from upstream
// for damsel-disasm. See THIRD_PARTY_NOTICES.md at the repository root and
// LICENSE-SWIFT.txt in this directory.

//! Port of the Swift demangler's `Demangler.cpp` for the `$s` mangling.
//!
//! Derived from the Swift project's demangler (lib/Demangling), Apache License 2.0 with
//! Runtime Library Exception; see LICENSE-SWIFT.txt.
//! Copyright (c) 2014 - 2017 Apple Inc. and the Swift project authors
//!
//! Function names follow the C++ ones (in snake case) so the two can be read side by
//! side. A C++ `NodePointer` that may be null is an `Option<Id>` here. Every C++
//! assertion, dereference of a null node and `fatal` call is an `Err`; the old
//! (`_T`) mangling and symbolic references (bytes `\x01`..`\x1f`) are not read.

#[cfg(test)]
use super::Limits;
use super::node::{Id, Kind, Payload, Tree};
use super::{MAX_TEXT_BYTES, Meter, Stop};

type N = Option<Id>;
type R = Result<N, Stop>;

const MAX_NUM_WORDS: usize = 26;
const MAX_REPEAT_COUNT: i32 = 2048;

/// Appends to an identifier under construction. The text of a node is at most
/// `MAX_TEXT_BYTES`, so an identifier that word substitutions or a decoded
/// punycode string would grow past it stops here, before the bytes are added.
fn extend_identifier(identifier: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Stop> {
    match identifier.len().checked_add(bytes.len()) {
        Some(total) if total <= MAX_TEXT_BYTES => {
            identifier.extend_from_slice(bytes);
            Ok(())
        }
        _ => Err(Stop::Output),
    }
}

fn is_digit(c: u8) -> bool {
    c.is_ascii_digit()
}

fn is_lower_letter(c: u8) -> bool {
    c.is_ascii_lowercase()
}

fn is_upper_letter(c: u8) -> bool {
    c.is_ascii_uppercase()
}

fn is_letter(c: u8) -> bool {
    is_lower_letter(c) || is_upper_letter(c)
}

fn is_word_start(c: u8) -> bool {
    !is_digit(c) && c != b'_' && c != 0
}

fn is_word_end(c: u8, prev: u8) -> bool {
    if c == b'_' || c == 0 {
        return true;
    }
    !is_upper_letter(prev) && is_upper_letter(c)
}

fn is_decl_name(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Identifier
            | Kind::LocalDeclName
            | Kind::PrivateDeclName
            | Kind::RelatedEntityDeclName
            | Kind::PrefixOperator
            | Kind::PostfixOperator
            | Kind::InfixOperator
            | Kind::TypeSymbolicReference
            | Kind::ProtocolSymbolicReference
            | Kind::ObjectiveCProtocolSymbolicReference
    )
}

fn is_any_generic(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Structure
            | Kind::Class
            | Kind::Enum
            | Kind::Protocol
            | Kind::ProtocolSymbolicReference
            | Kind::ObjectiveCProtocolSymbolicReference
            | Kind::OtherNominalType
            | Kind::TypeAlias
            | Kind::TypeSymbolicReference
            | Kind::BuiltinTupleType
    )
}

fn is_entity(kind: Kind) -> bool {
    kind == Kind::Type || kind.is_context()
}

fn is_requirement(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::DependentGenericParamPackMarker
            | Kind::DependentGenericSameTypeRequirement
            | Kind::DependentGenericSameShapeRequirement
            | Kind::DependentGenericLayoutRequirement
            | Kind::DependentGenericConformanceRequirement
            | Kind::DependentGenericInverseConformanceRequirement
    )
}

/// `isFunctionAttr`.
pub(super) fn is_function_attr(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::FunctionSignatureSpecialization
            | Kind::GenericSpecialization
            | Kind::GenericSpecializationPrespecialized
            | Kind::InlinedGenericFunction
            | Kind::GenericSpecializationNotReAbstracted
            | Kind::GenericPartialSpecialization
            | Kind::GenericPartialSpecializationNotReAbstracted
            | Kind::GenericSpecializationInResilienceDomain
            | Kind::ObjCAttribute
            | Kind::NonObjCAttribute
            | Kind::DynamicAttribute
            | Kind::DirectMethodReferenceAttribute
            | Kind::VTableAttribute
            | Kind::PartialApplyForwarder
            | Kind::PartialApplyObjCForwarder
            | Kind::OutlinedVariable
            | Kind::OutlinedReadOnlyObject
            | Kind::OutlinedBridgedMethod
            | Kind::MergedFunction
            | Kind::DistributedThunk
            | Kind::DistributedAccessor
            | Kind::DynamicallyReplaceableFunctionImpl
            | Kind::DynamicallyReplaceableFunctionKey
            | Kind::DynamicallyReplaceableFunctionVar
            | Kind::AsyncFunctionPointer
            | Kind::AsyncAwaitResumePartialFunction
            | Kind::AsyncSuspendResumePartialFunction
            | Kind::AccessibleFunctionRecord
            | Kind::BackDeploymentThunk
            | Kind::BackDeploymentFallback
            | Kind::HasSymbolQuery
    )
}

/// `nodeConsumesGenericArgs`.
fn node_consumes_generic_args(kind: Kind) -> bool {
    !matches!(
        kind,
        Kind::Variable
            | Kind::Subscript
            | Kind::ImplicitClosure
            | Kind::ExplicitClosure
            | Kind::DefaultArgumentInitializer
            | Kind::Initializer
            | Kind::PropertyWrapperBackingInitializer
            | Kind::PropertyWrapperInitFromProjectedValue
            | Kind::Static
    )
}

/// Parses a `$s` or `_$s` mangled name (`Demangler::demangleSymbol`) with a
/// fresh meter (tests).
#[cfg(test)]
pub(super) fn demangle_symbol(text: &[u8], limits: Limits) -> Result<(Tree, Id), Stop> {
    let (result, _) = demangle_symbol_metered(text, Meter::new(limits));
    result?.ok_or(Stop::Malformed)
}

/// `Context::demangleSymbolAsNode` for a nested name: the caller's meter goes in
/// and comes back, so the nested reading is paid from the same budget.
/// `Ok(None)` is the C++ null root.
pub(super) fn demangle_symbol_metered(
    text: &[u8],
    meter: Meter,
) -> (Result<Option<(Tree, Id)>, Stop>, Meter) {
    let mut demangler = Demangler {
        text,
        pos: 0,
        tree: Tree::default(),
        node_stack: Vec::new(),
        substitutions: Vec::new(),
        words: Vec::new(),
        meter,
    };
    let outcome = demangler.demangle_symbol();
    let result = match outcome {
        Ok(Some(root)) => Ok(Some((demangler.tree, root))),
        Ok(None) => Ok(None),
        Err(stop) => Err(stop),
    };
    (result, demangler.meter)
}

pub(super) struct Demangler<'a> {
    text: &'a [u8],
    pos: usize,
    pub(super) tree: Tree,
    node_stack: Vec<Id>,
    substitutions: Vec<Id>,
    words: Vec<&'a [u8]>,
    meter: Meter,
}

impl<'a> Demangler<'a> {
    // ---- cursor ------------------------------------------------------

    fn peek_char(&self) -> u8 {
        self.text.get(self.pos).copied().unwrap_or(0)
    }

    fn next_char(&mut self) -> u8 {
        match self.text.get(self.pos) {
            Some(&c) => {
                self.pos = self.pos.saturating_add(1);
                c
            }
            None => 0,
        }
    }

    fn next_if(&mut self, c: u8) -> bool {
        if self.peek_char() != c {
            return false;
        }
        self.pos = self.pos.saturating_add(1);
        true
    }

    /// `pushBack`: asserts `Pos > 0`.
    fn push_back(&mut self) -> Result<(), Stop> {
        self.pos = self.pos.checked_sub(1).ok_or(Stop::Malformed)?;
        Ok(())
    }

    fn consume_all(&mut self) -> &'a [u8] {
        let rest = self.text.get(self.pos..).unwrap_or(&[]);
        self.pos = self.text.len();
        rest
    }

    // ---- node stack --------------------------------------------------

    fn push_node(&mut self, node: Id) -> Result<(), Stop> {
        self.meter.tick()?;
        self.node_stack.push(node);
        Ok(())
    }

    fn pop_node(&mut self) -> Result<N, Stop> {
        self.meter.tick()?;
        Ok(self.node_stack.pop())
    }

    fn pop_node_kind(&mut self, kind: Kind) -> R {
        self.pop_node_if(|k| k == kind)
    }

    fn pop_node_if(&mut self, pred: impl Fn(Kind) -> bool) -> R {
        self.meter.tick()?;
        let Some(&top) = self.node_stack.last() else {
            return Ok(None);
        };
        if !pred(self.tree.kind(top)?) {
            return Ok(None);
        }
        Ok(self.node_stack.pop())
    }

    fn add_substitution(&mut self, node: N) -> Result<(), Stop> {
        if let Some(node) = node {
            self.meter.tick()?;
            self.substitutions.push(node);
        }
        Ok(())
    }

    // ---- node creation -----------------------------------------------

    fn create_node(&mut self, kind: Kind) -> Result<Id, Stop> {
        self.meter.tick()?;
        self.tree.push(kind, Payload::None)
    }

    fn create_node_index(&mut self, kind: Kind, index: u64) -> Result<Id, Stop> {
        self.meter.tick()?;
        self.tree.push(kind, Payload::Index(index))
    }

    fn create_node_text(&mut self, kind: Kind, text: &str) -> Result<Id, Stop> {
        self.meter.charge((text.len() / 16).saturating_add(1))?;
        self.tree.push(kind, Payload::Text(text.to_owned()))
    }

    fn create_node_bytes(&mut self, kind: Kind, text: &[u8]) -> Result<Id, Stop> {
        let text = std::str::from_utf8(text).map_err(|_| Stop::Malformed)?;
        self.create_node_text(kind, text)
    }

    /// `Node::addChild` on a node that exists.
    fn node_add_child(&mut self, parent: Id, child: Id) -> Result<(), Stop> {
        self.meter.tick()?;
        self.tree.add_child(parent, child)
    }

    fn kind_of(&self, id: Id) -> Result<Kind, Stop> {
        self.tree.kind(id)
    }

    /// `Demangler::addChild`: the parent when both exist, else null.
    fn add_child(&mut self, parent: N, child: N) -> R {
        let (Some(parent_id), Some(child_id)) = (parent, child) else {
            return Ok(None);
        };
        self.node_add_child(parent_id, child_id)?;
        Ok(Some(parent_id))
    }

    fn create_with_child(&mut self, kind: Kind, child: N) -> R {
        let Some(child) = child else {
            return Ok(None);
        };
        let node = self.create_node(kind)?;
        self.node_add_child(node, child)?;
        Ok(Some(node))
    }

    fn create_type(&mut self, child: N) -> R {
        self.create_with_child(Kind::Type, child)
    }

    fn create_with_children(&mut self, kind: Kind, children: &[N]) -> R {
        let mut ids = Vec::with_capacity(children.len());
        for child in children {
            match child {
                Some(id) => ids.push(*id),
                None => return Ok(None),
            }
        }
        let node = self.create_node(kind)?;
        for id in ids {
            self.node_add_child(node, id)?;
        }
        Ok(Some(node))
    }

    fn create_with_popped_type(&mut self, kind: Kind) -> R {
        let ty = self.pop_node_kind(Kind::Type)?;
        self.create_with_child(kind, ty)
    }

    fn change_kind(&mut self, node: N, new_kind: Kind) -> R {
        let Some(node) = node else {
            return Ok(None);
        };
        // The copy costs the children and the text, charged before it is made.
        let (child_count, text_len) = {
            let source = self.tree.node(node)?;
            let text_len = match &source.payload {
                Payload::Text(text) => text.len(),
                _ => 0,
            };
            (source.children.len(), text_len)
        };
        self.meter
            .charge(child_count.saturating_add(text_len / 16).saturating_add(1))?;
        let payload = self.tree.node(node)?.payload.clone();
        let children = self.tree.node(node)?.children.clone();
        let new_node = self.tree.push(new_kind, payload)?;
        for child in children {
            self.tree.add_child(new_node, child)?;
        }
        Ok(Some(new_node))
    }

    // ---- entry points ------------------------------------------------

    /// `Demangler::demangleSymbol`.
    fn demangle_symbol(&mut self) -> R {
        // getManglingPrefixLength: `$s` or `_$s` (the caller refuses the others).
        // `_Tt` goes to the old demangler and `_T0` sets IsOldFunctionTypeMangling.
        if self.text.starts_with(b"_Tt") || self.text.starts_with(b"_T0") {
            return Err(Stop::Unsupported);
        }
        let prefix_length = [
            &b"$S"[..],
            &b"_$S"[..],
            &b"$s"[..],
            &b"_$s"[..],
            &b"@__swiftmacro_"[..],
        ]
        .iter()
        .find(|prefix| self.text.starts_with(prefix))
        .map_or(0, |prefix| prefix.len());
        if prefix_length == 0 {
            return Ok(None);
        }
        self.pos = prefix_length;
        if !self.parse_and_push_nodes()? {
            return Ok(None);
        }
        // An unmangled suffix (`.1`) that follows function attributes sits above
        // them on the stack, so the attribute loop below does not see them and
        // the Swift demangler this code is ported from prints the attributes
        // and the suffix in the wrong places (later Swift versions fixed it).
        // That is not a reading to give: no reading.
        if let [.., attr, suffix] = self.node_stack.as_slice()
            && self.tree.kind(*suffix)? == Kind::Suffix
            && is_function_attr(self.tree.kind(*attr)?)
        {
            return Err(Stop::Unsupported);
        }
        let top_level = self.create_node(Kind::Global)?;
        let mut parent = top_level;
        while let Some(func_attr) = self.pop_node_if(is_function_attr)? {
            self.node_add_child(parent, func_attr)?;
            let kind = self.kind_of(func_attr)?;
            if kind == Kind::PartialApplyForwarder || kind == Kind::PartialApplyObjCForwarder {
                parent = func_attr;
            }
        }
        let stack = self.node_stack.clone();
        for nd in stack {
            self.meter.tick()?;
            match self.kind_of(nd)? {
                Kind::Type => {
                    // getFirstChild may be null: addChild asserts.
                    let child = self.tree.first_child_req(nd)?;
                    self.node_add_child(parent, child)?;
                }
                _ => self.node_add_child(parent, nd)?,
            }
        }
        if self.tree.num_children(top_level)? == 0 {
            return Ok(None);
        }
        Ok(Some(top_level))
    }

    fn parse_and_push_nodes(&mut self) -> Result<bool, Stop> {
        let text_size = self.text.len();
        while self.pos < text_size {
            match self.demangle_operator()? {
                Some(node) => self.push_node(node)?,
                None => return Ok(false),
            }
        }
        Ok(true)
    }

    fn demangle_type_mangling(&mut self) -> R {
        let ty = self.pop_node_kind(Kind::Type)?;
        let label_list = self.pop_function_param_labels(ty)?;
        let type_mangling = self.create_node(Kind::TypeMangling)?;
        self.add_child(Some(type_mangling), label_list)?;
        self.add_child(Some(type_mangling), ty)
    }

    fn demangle_type_annotation(&mut self) -> R {
        match self.next_char() {
            b'a' => Ok(Some(self.create_node(Kind::AsyncAnnotation)?)),
            b'A' => Ok(Some(self.create_node(Kind::IsolatedAnyFunctionType)?)),
            b'b' => Ok(Some(self.create_node(Kind::ConcurrentFunctionType)?)),
            b'c' => {
                let child = self.pop_type_and_get_child()?;
                self.create_with_child(Kind::GlobalActorFunctionType, child)
            }
            b'i' => {
                let child = self.pop_type_and_get_child()?;
                let inner = self.create_with_child(Kind::Isolated, child)?;
                self.create_type(inner)
            }
            b'j' => self.demangle_differentiable_function_type(),
            b'k' => {
                let child = self.pop_type_and_get_child()?;
                let inner = self.create_with_child(Kind::NoDerivative, child)?;
                self.create_type(inner)
            }
            b'K' => {
                let child = self.pop_type_and_get_child()?;
                self.create_with_child(Kind::TypedThrowsAnnotation, child)
            }
            b't' => {
                let child = self.pop_type_and_get_child()?;
                let inner = self.create_with_child(Kind::CompileTimeConst, child)?;
                self.create_type(inner)
            }
            b'T' => Ok(Some(self.create_node(Kind::SendingResultFunctionType)?)),
            b'u' => {
                let child = self.pop_type_and_get_child()?;
                let inner = self.create_with_child(Kind::Sending, child)?;
                self.create_type(inner)
            }
            b'l' => self.demangle_lifetime_dependence_kind(false),
            b'L' => self.demangle_lifetime_dependence_kind(true),
            _ => Ok(None),
        }
    }

    /// `Demangler::demangleOperator`. The `\x01`..`\x0c` symbolic references (and
    /// `\xff`, which the C++ skips and this reader refuses) cannot be read here: the resolver of the
    /// C++ library is null, so they end the parse, as they do there.
    fn demangle_operator(&mut self) -> R {
        self.meter.tick()?;
        let c = self.next_char();
        match c {
            // The C++ skips byte 0xFF and reads on (a self-call with no depth
            // count). A `&str` never holds that byte; a reader fed raw bytes
            // would refuse it.
            0xFF => Err(Stop::Unsupported),
            1..=12 => Ok(None),
            b'A' => self.demangle_multi_substitutions(),
            b'B' => self.demangle_builtin_type(),
            b'C' => self.demangle_any_generic_type(Kind::Class),
            b'D' => self.demangle_type_mangling(),
            b'E' => self.demangle_extension_context(),
            b'F' => self.demangle_plain_function(),
            b'G' => self.demangle_bound_generic_type(),
            b'H' => match self.next_char() {
                b'A' => self.demangle_dependent_protocol_conformance_associated(),
                b'C' => self.demangle_concrete_protocol_conformance(),
                b'D' => self.demangle_dependent_protocol_conformance_root(),
                b'I' => self.demangle_dependent_protocol_conformance_inherited(),
                b'P' => {
                    let proto = self.pop_protocol()?;
                    self.create_with_child(Kind::ProtocolConformanceRefInTypeModule, proto)
                }
                b'p' => {
                    let proto = self.pop_protocol()?;
                    self.create_with_child(Kind::ProtocolConformanceRefInProtocolModule, proto)
                }
                b'X' => self.demangle_pack_protocol_conformance(),
                b'c' => {
                    let conformance = self.pop_protocol_conformance()?;
                    self.create_with_child(Kind::ProtocolConformanceDescriptorRecord, conformance)
                }
                b'n' => self.create_with_popped_type(Kind::NominalTypeDescriptorRecord),
                b'o' => {
                    let node = self.pop_node()?;
                    self.create_with_child(Kind::OpaqueTypeDescriptorRecord, node)
                }
                b'r' => {
                    let proto = self.pop_protocol()?;
                    self.create_with_child(Kind::ProtocolDescriptorRecord, proto)
                }
                b'F' => Ok(Some(self.create_node(Kind::AccessibleFunctionRecord)?)),
                _ => {
                    self.push_back()?;
                    self.push_back()?;
                    self.demangle_identifier()
                }
            },
            b'I' => self.demangle_impl_function_type(),
            b'K' => Ok(Some(self.create_node(Kind::ThrowsAnnotation)?)),
            b'L' => self.demangle_local_identifier(),
            b'M' => self.demangle_metatype(),
            b'N' => {
                let ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_child(Kind::TypeMetadata, ty)
            }
            b'O' => self.demangle_any_generic_type(Kind::Enum),
            b'P' => self.demangle_any_generic_type(Kind::Protocol),
            b'Q' => self.demangle_archetype(),
            b'R' => self.demangle_generic_requirement(),
            b'S' => self.demangle_standard_substitution(),
            b'T' => self.demangle_thunk_or_specialization(),
            b'V' => self.demangle_any_generic_type(Kind::Structure),
            b'W' => self.demangle_witness(),
            b'X' => self.demangle_special_type(),
            b'Y' => self.demangle_type_annotation(),
            b'Z' => {
                let entity = self.pop_node_if(is_entity)?;
                self.create_with_child(Kind::Static, entity)
            }
            b'a' => self.demangle_any_generic_type(Kind::TypeAlias),
            b'c' => self.pop_function_type(Kind::FunctionType, false),
            b'd' => Ok(Some(self.create_node(Kind::VariadicMarker)?)),
            b'f' => self.demangle_function_entity(),
            b'g' => self.demangle_retroactive_conformance(),
            b'h' => {
                let child = self.pop_type_and_get_child()?;
                let inner = self.create_with_child(Kind::Shared, child)?;
                self.create_type(inner)
            }
            b'i' => self.demangle_subscript(),
            b'l' => self.demangle_generic_signature(false),
            b'm' => {
                let ty = self.pop_node_kind(Kind::Type)?;
                let inner = self.create_with_child(Kind::Metatype, ty)?;
                self.create_type(inner)
            }
            b'n' => {
                let child = self.pop_type_and_get_child()?;
                let inner = self.create_with_child(Kind::Owned, child)?;
                self.create_type(inner)
            }
            b'o' => self.demangle_operator_identifier(),
            b'p' => self.demangle_protocol_list_type(),
            b'q' => {
                let param = self.demangle_generic_param_index()?;
                self.create_type(param)
            }
            b'r' => self.demangle_generic_signature(true),
            b's' => Ok(Some(self.create_node_text(Kind::Module, "Swift")?)),
            b't' => self.pop_tuple(),
            b'u' => self.demangle_generic_type(),
            b'v' => self.demangle_variable(),
            b'w' => self.demangle_value_witness(),
            b'x' => {
                let param = self.get_dependent_generic_param_type(0, 0)?;
                self.create_type(param)
            }
            b'y' => Ok(Some(self.create_node(Kind::EmptyList)?)),
            b'z' => {
                let child = self.pop_type_and_get_child()?;
                let inner = self.create_with_child(Kind::InOut, child)?;
                self.create_type(inner)
            }
            b'_' => Ok(Some(self.create_node(Kind::FirstElementMarker)?)),
            b'.' => {
                self.push_back()?;
                let rest = self.consume_all();
                Ok(Some(self.create_node_bytes(Kind::Suffix, rest)?))
            }
            _ => {
                self.push_back()?;
                self.demangle_identifier()
            }
        }
    }

    /// `demangleNatural`: an `int`; -1000 is no number. The C++ wraps on
    /// overflow (and a ten-digit count may wrap to a different positive number);
    /// here a number that does not fit in an `int` is no number, so the name
    /// is not read.
    fn demangle_natural(&mut self) -> i32 {
        if !is_digit(self.peek_char()) {
            return -1000;
        }
        let mut num: i32 = 0;
        loop {
            let c = self.peek_char();
            if !is_digit(c) {
                return num;
            }
            let digit = i32::from(c.wrapping_sub(b'0'));
            let Some(new_num) = num.checked_mul(10).and_then(|n| n.checked_add(digit)) else {
                return -1000;
            };
            num = new_num;
            self.next_char();
        }
    }

    fn demangle_index(&mut self) -> i32 {
        if self.next_if(b'_') {
            return 0;
        }
        let num = self.demangle_natural();
        if num >= 0 && self.next_if(b'_') {
            return num.wrapping_add(1);
        }
        -1000
    }

    fn demangle_index_as_node(&mut self) -> R {
        let idx = self.demangle_index();
        if idx >= 0 {
            return Ok(Some(self.create_node_index(Kind::Number, idx as u64)?));
        }
        Ok(None)
    }

    fn demangle_multi_substitutions(&mut self) -> R {
        let mut repeat_count: i32 = -1;
        loop {
            self.meter.tick()?;
            let c = self.next_char();
            if c == 0 {
                return Ok(None);
            }
            if is_lower_letter(c) {
                let nd =
                    self.push_multi_substitutions(repeat_count, usize::from(c.wrapping_sub(b'a')))?;
                let Some(nd) = nd else {
                    return Ok(None);
                };
                self.push_node(nd)?;
                repeat_count = -1;
                continue;
            }
            if is_upper_letter(c) {
                return self
                    .push_multi_substitutions(repeat_count, usize::from(c.wrapping_sub(b'A')));
            }
            if c == b'_' {
                // `unsigned Idx = RepeatCount + 27`
                let idx = (repeat_count as u32).wrapping_add(27) as usize;
                return Ok(self.substitutions.get(idx).copied());
            }
            self.push_back()?;
            repeat_count = self.demangle_natural();
            if repeat_count < 0 {
                return Ok(None);
            }
        }
    }

    fn push_multi_substitutions(&mut self, repeat_count: i32, subst_idx: usize) -> R {
        let Some(&nd) = self.substitutions.get(subst_idx) else {
            return Ok(None);
        };
        if repeat_count > MAX_REPEAT_COUNT {
            return Ok(None);
        }
        let mut count = repeat_count;
        while count > 1 {
            count = count.saturating_sub(1);
            self.push_node(nd)?;
        }
        Ok(Some(nd))
    }

    fn create_swift_type(&mut self, type_kind: Kind, name: &str) -> R {
        let module = self.create_node_text(Kind::Module, "Swift")?;
        let ident = self.create_node_text(Kind::Identifier, name)?;
        let inner = self.create_with_children(type_kind, &[Some(module), Some(ident)])?;
        self.create_type(inner)
    }

    fn demangle_standard_substitution(&mut self) -> R {
        match self.next_char() {
            b'o' => Ok(Some(self.create_node_text(Kind::Module, "__C")?)),
            b'C' => Ok(Some(
                self.create_node_text(Kind::Module, "__C_Synthesized")?,
            )),
            b'g' => {
                let optional = self.create_swift_type(Kind::Enum, "Optional")?;
                let popped = self.pop_node_kind(Kind::Type)?;
                let list = self.create_with_child(Kind::TypeList, popped)?;
                let bound = self.create_with_children(Kind::BoundGenericEnum, &[optional, list])?;
                let optional_ty = self.create_type(bound)?;
                self.add_substitution(optional_ty)?;
                Ok(optional_ty)
            }
            _ => {
                self.push_back()?;
                let repeat_count = self.demangle_natural();
                if repeat_count > MAX_REPEAT_COUNT {
                    return Ok(None);
                }
                let second_level = self.next_if(b'c');
                let subst = self.next_char();
                let Some(nd) = self.create_standard_substitution(subst, second_level)? else {
                    return Ok(None);
                };
                let mut count = repeat_count;
                while count > 1 {
                    count = count.saturating_sub(1);
                    self.push_node(nd)?;
                }
                Ok(Some(nd))
            }
        }
    }

    fn create_standard_substitution(&mut self, subst: u8, second_level: bool) -> R {
        let (kind, name) = if second_level {
            match subst {
                b'A' => (Kind::Protocol, "Actor"),
                b'C' => (Kind::Structure, "CheckedContinuation"),
                b'c' => (Kind::Structure, "UnsafeContinuation"),
                b'E' => (Kind::Structure, "CancellationError"),
                b'e' => (Kind::Structure, "UnownedSerialExecutor"),
                b'F' => (Kind::Protocol, "Executor"),
                b'f' => (Kind::Protocol, "SerialExecutor"),
                b'G' => (Kind::Structure, "TaskGroup"),
                b'g' => (Kind::Structure, "ThrowingTaskGroup"),
                b'h' => (Kind::Protocol, "TaskExecutor"),
                b'I' => (Kind::Protocol, "AsyncIteratorProtocol"),
                b'i' => (Kind::Protocol, "AsyncSequence"),
                b'J' => (Kind::Structure, "UnownedJob"),
                b'M' => (Kind::Class, "MainActor"),
                b'P' => (Kind::Structure, "TaskPriority"),
                b'S' => (Kind::Structure, "AsyncStream"),
                b's' => (Kind::Structure, "AsyncThrowingStream"),
                b'T' => (Kind::Structure, "Task"),
                b't' => (Kind::Structure, "UnsafeCurrentTask"),
                _ => return Ok(None),
            }
        } else {
            match subst {
                b'A' => (Kind::Structure, "AutoreleasingUnsafeMutablePointer"),
                b'a' => (Kind::Structure, "Array"),
                b'b' => (Kind::Structure, "Bool"),
                b'D' => (Kind::Structure, "Dictionary"),
                b'd' => (Kind::Structure, "Double"),
                b'f' => (Kind::Structure, "Float"),
                b'h' => (Kind::Structure, "Set"),
                b'I' => (Kind::Structure, "DefaultIndices"),
                b'i' => (Kind::Structure, "Int"),
                b'J' => (Kind::Structure, "Character"),
                b'N' => (Kind::Structure, "ClosedRange"),
                b'n' => (Kind::Structure, "Range"),
                b'O' => (Kind::Structure, "ObjectIdentifier"),
                b'P' => (Kind::Structure, "UnsafePointer"),
                b'p' => (Kind::Structure, "UnsafeMutablePointer"),
                b'R' => (Kind::Structure, "UnsafeBufferPointer"),
                b'r' => (Kind::Structure, "UnsafeMutableBufferPointer"),
                b'S' => (Kind::Structure, "String"),
                b's' => (Kind::Structure, "Substring"),
                b'u' => (Kind::Structure, "UInt"),
                b'V' => (Kind::Structure, "UnsafeRawPointer"),
                b'v' => (Kind::Structure, "UnsafeMutableRawPointer"),
                b'W' => (Kind::Structure, "UnsafeRawBufferPointer"),
                b'w' => (Kind::Structure, "UnsafeMutableRawBufferPointer"),
                b'q' => (Kind::Enum, "Optional"),
                b'B' => (Kind::Protocol, "BinaryFloatingPoint"),
                b'E' => (Kind::Protocol, "Encodable"),
                b'e' => (Kind::Protocol, "Decodable"),
                b'F' => (Kind::Protocol, "FloatingPoint"),
                b'G' => (Kind::Protocol, "RandomNumberGenerator"),
                b'H' => (Kind::Protocol, "Hashable"),
                b'j' => (Kind::Protocol, "Numeric"),
                b'K' => (Kind::Protocol, "BidirectionalCollection"),
                b'k' => (Kind::Protocol, "RandomAccessCollection"),
                b'L' => (Kind::Protocol, "Comparable"),
                b'l' => (Kind::Protocol, "Collection"),
                b'M' => (Kind::Protocol, "MutableCollection"),
                b'm' => (Kind::Protocol, "RangeReplaceableCollection"),
                b'Q' => (Kind::Protocol, "Equatable"),
                b'T' => (Kind::Protocol, "Sequence"),
                b't' => (Kind::Protocol, "IteratorProtocol"),
                b'U' => (Kind::Protocol, "UnsignedInteger"),
                b'X' => (Kind::Protocol, "RangeExpression"),
                b'x' => (Kind::Protocol, "Strideable"),
                b'Y' => (Kind::Protocol, "RawRepresentable"),
                b'y' => (Kind::Protocol, "StringProtocol"),
                b'Z' => (Kind::Protocol, "SignedInteger"),
                b'z' => (Kind::Protocol, "BinaryInteger"),
                _ => return Ok(None),
            }
        };
        self.create_swift_type(kind, name)
    }

    fn demangle_identifier(&mut self) -> R {
        let mut has_word_substs = false;
        let mut is_punycoded = false;
        let c = self.peek_char();
        if !is_digit(c) {
            return Ok(None);
        }
        if c == b'0' {
            self.next_char();
            if self.peek_char() == b'0' {
                self.next_char();
                is_punycoded = true;
            } else {
                has_word_substs = true;
            }
        }
        let mut identifier: Vec<u8> = Vec::new();
        loop {
            self.meter.tick()?;
            while has_word_substs && is_letter(self.peek_char()) {
                let c = self.next_char();
                let word_idx;
                if is_lower_letter(c) {
                    word_idx = usize::from(c.wrapping_sub(b'a'));
                } else {
                    word_idx = usize::from(c.wrapping_sub(b'A'));
                    has_word_substs = false;
                }
                if word_idx >= self.words.len() {
                    return Ok(None);
                }
                let Some(slice) = self.words.get(word_idx).copied() else {
                    return Ok(None);
                };
                self.meter.charge((slice.len() / 16).saturating_add(1))?;
                extend_identifier(&mut identifier, slice)?;
            }
            if self.next_if(b'0') {
                break;
            }
            let num_chars = self.demangle_natural();
            if num_chars <= 0 {
                return Ok(None);
            }
            if is_punycoded {
                self.next_if(b'_');
            }
            let num_chars = num_chars as usize;
            let end = match self.pos.checked_add(num_chars) {
                Some(end) if end <= self.text.len() => end,
                _ => return Ok(None),
            };
            let slice: &'a [u8] = self.text.get(self.pos..end).ok_or(Stop::Malformed)?;
            self.meter.charge((slice.len() / 8).saturating_add(1))?;
            if is_punycoded {
                let Some(decoded) = super::punycode::decode_punycode_utf8(slice, &mut self.meter)?
                else {
                    return Ok(None);
                };
                self.meter.charge((decoded.len() / 8).saturating_add(1))?;
                extend_identifier(&mut identifier, decoded.as_bytes())?;
            } else {
                extend_identifier(&mut identifier, slice)?;
                let mut word_start_pos: Option<usize> = None;
                let len = slice.len();
                // Not charged per byte: `slice` is part of the input, which is at
                // most `MAX_MANGLED_BYTES` (a nested name is refused over it too),
                // and the slice was charged `len / 8 + 1` above.
                for idx in 0..=len {
                    let c = if idx < len {
                        slice.get(idx).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    if let Some(start) = word_start_pos {
                        let prev = idx
                            .checked_sub(1)
                            .and_then(|p| slice.get(p))
                            .copied()
                            .unwrap_or(0);
                        if is_word_end(c, prev) {
                            if idx.saturating_sub(start) >= 2 && self.words.len() < MAX_NUM_WORDS {
                                let word = slice.get(start..idx).ok_or(Stop::Malformed)?;
                                self.words.push(word);
                            }
                            word_start_pos = None;
                        }
                    }
                    if word_start_pos.is_none() && is_word_start(c) {
                        word_start_pos = Some(idx);
                    }
                }
            }
            self.pos = end;
            if !has_word_substs {
                break;
            }
        }
        if identifier.is_empty() {
            return Ok(None);
        }
        let ident = self.create_node_bytes(Kind::Identifier, &identifier)?;
        self.add_substitution(Some(ident))?;
        Ok(Some(ident))
    }

    fn demangle_operator_identifier(&mut self) -> R {
        let Some(ident) = self.pop_node_kind(Kind::Identifier)? else {
            return Ok(None);
        };
        const OP_CHAR_TABLE: &[u8] = b"& @/= >    <*!|+?%-~   ^ .";
        let mut op_str: Vec<u8> = Vec::new();
        for &c in self.tree.text(ident)?.as_bytes() {
            self.meter.tick()?;
            if c >= 0x80 {
                op_str.push(c);
                continue;
            }
            if !is_lower_letter(c) {
                return Ok(None);
            }
            let o = OP_CHAR_TABLE
                .get(usize::from(c.wrapping_sub(b'a')))
                .copied()
                .unwrap_or(b' ');
            if o == b' ' {
                return Ok(None);
            }
            op_str.push(o);
        }
        match self.next_char() {
            b'i' => Ok(Some(self.create_node_bytes(Kind::InfixOperator, &op_str)?)),
            b'p' => Ok(Some(self.create_node_bytes(Kind::PrefixOperator, &op_str)?)),
            b'P' => Ok(Some(
                self.create_node_bytes(Kind::PostfixOperator, &op_str)?,
            )),
            _ => Ok(None),
        }
    }

    fn demangle_local_identifier(&mut self) -> R {
        if self.next_if(b'L') {
            let discriminator = self.pop_node_kind(Kind::Identifier)?;
            let name = self.pop_node_if(is_decl_name)?;
            return self.create_with_children(Kind::PrivateDeclName, &[discriminator, name]);
        }
        if self.next_if(b'l') {
            let discriminator = self.pop_node_kind(Kind::Identifier)?;
            return self.create_with_child(Kind::PrivateDeclName, discriminator);
        }
        let p = self.peek_char();
        if (b'a'..=b'j').contains(&p) || (b'A'..=b'J').contains(&p) {
            let related_entity_kind = self.next_char();
            let kind_nd = self.create_node_bytes(Kind::Identifier, &[related_entity_kind])?;
            let name = self.pop_node()?;
            let result = self.create_node(Kind::RelatedEntityDeclName)?;
            self.add_child(Some(result), Some(kind_nd))?;
            return self.add_child(Some(result), name);
        }
        let discriminator = self.demangle_index_as_node()?;
        let name = self.pop_node_if(is_decl_name)?;
        self.create_with_children(Kind::LocalDeclName, &[discriminator, name])
    }

    fn pop_module(&mut self) -> R {
        if let Some(ident) = self.pop_node_kind(Kind::Identifier)? {
            return self.change_kind(Some(ident), Kind::Module);
        }
        self.pop_node_kind(Kind::Module)
    }

    fn pop_context(&mut self) -> R {
        if let Some(module) = self.pop_module()? {
            return Ok(Some(module));
        }
        if let Some(ty) = self.pop_node_kind(Kind::Type)? {
            if self.tree.num_children(ty)? != 1 {
                return Ok(None);
            }
            let child = self.tree.first_child_req(ty)?;
            if !self.kind_of(child)?.is_context() {
                return Ok(None);
            }
            return Ok(Some(child));
        }
        self.pop_node_if(Kind::is_context)
    }

    fn pop_type_and_get_child(&mut self) -> R {
        let Some(ty) = self.pop_node_kind(Kind::Type)? else {
            return Ok(None);
        };
        if self.tree.num_children(ty)? != 1 {
            return Ok(None);
        }
        self.tree.first_child(ty)
    }

    fn pop_type_and_get_any_generic(&mut self) -> R {
        let child = self.pop_type_and_get_child()?;
        if let Some(child) = child
            && is_any_generic(self.kind_of(child)?)
        {
            return Ok(Some(child));
        }
        Ok(None)
    }

    fn demangle_builtin_type(&mut self) -> R {
        const MAX_TYPE_SIZE: i32 = 4096;
        let ty = match self.next_char() {
            b'b' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.BridgeObject")?,
            b'B' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.UnsafeValueBuffer")?,
            b'e' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.Executor")?,
            b'f' => {
                let size = self.demangle_index().wrapping_sub(1);
                if size <= 0 || size > MAX_TYPE_SIZE {
                    return Ok(None);
                }
                self.create_node_text(Kind::BuiltinTypeName, &format!("Builtin.FPIEEE{size}"))?
            }
            b'i' => {
                let size = self.demangle_index().wrapping_sub(1);
                if size <= 0 || size > MAX_TYPE_SIZE {
                    return Ok(None);
                }
                self.create_node_text(Kind::BuiltinTypeName, &format!("Builtin.Int{size}"))?
            }
            b'I' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.IntLiteral")?,
            b'v' => {
                let elts = self.demangle_index().wrapping_sub(1);
                if elts <= 0 || elts > MAX_TYPE_SIZE {
                    return Ok(None);
                }
                let Some(elt_type) = self.pop_type_and_get_child()? else {
                    return Ok(None);
                };
                if self.kind_of(elt_type)? != Kind::BuiltinTypeName {
                    return Ok(None);
                }
                let elt_text = self.tree.text(elt_type)?;
                let Some(rest) = elt_text.strip_prefix("Builtin.") else {
                    return Ok(None);
                };
                let name = format!("Builtin.Vec{elts}x{rest}");
                self.create_node_text(Kind::BuiltinTypeName, &name)?
            }
            b'O' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.UnknownObject")?,
            b'o' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.NativeObject")?,
            b'p' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.RawPointer")?,
            b'j' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.Job")?,
            b'D' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.DefaultActorStorage")?,
            b'd' => self.create_node_text(
                Kind::BuiltinTypeName,
                "Builtin.NonDefaultDistributedActorStorage",
            )?,
            b'c' => {
                self.create_node_text(Kind::BuiltinTypeName, "Builtin.RawUnsafeContinuation")?
            }
            b't' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.SILToken")?,
            b'w' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.Word")?,
            b'P' => self.create_node_text(Kind::BuiltinTypeName, "Builtin.PackIndex")?,
            b'T' => self.create_node(Kind::BuiltinTupleType)?,
            _ => return Ok(None),
        };
        self.create_type(Some(ty))
    }

    fn demangle_any_generic_type(&mut self, kind: Kind) -> R {
        let name = self.pop_node_if(is_decl_name)?;
        let ctx = self.pop_context()?;
        let inner = self.create_with_children(kind, &[ctx, name])?;
        let nty = self.create_type(inner)?;
        self.add_substitution(nty)?;
        Ok(nty)
    }

    fn demangle_extension_context(&mut self) -> R {
        let gen_sig = self.pop_node_kind(Kind::DependentGenericSignature)?;
        let module = self.pop_module()?;
        let ty = self.pop_type_and_get_any_generic()?;
        let mut ext = self.create_with_children(Kind::Extension, &[module, ty])?;
        if gen_sig.is_some() {
            ext = self.add_child(ext, gen_sig)?;
        }
        Ok(ext)
    }

    /// `setParentForOpaqueReturnTypeNodes`.
    fn set_parent_for_opaque_return_type_nodes(&mut self, parent: N, visited: N) -> R {
        let (Some(parent_id), Some(visited_id)) = (parent, visited) else {
            return Ok(None);
        };
        self.meter.enter()?;
        let result = self.set_parent_inner(parent_id, visited_id);
        self.meter.leave();
        result?;
        Ok(parent)
    }

    fn set_parent_inner(&mut self, parent: Id, visited: Id) -> Result<(), Stop> {
        let kind = self.kind_of(visited)?;
        if kind == Kind::OpaqueReturnType {
            if let Some(last) = self.tree.last_child(visited)?
                && self.kind_of(last)? == Kind::OpaqueReturnTypeParent
            {
                return Ok(());
            }
            let parent_node =
                self.create_node_index(Kind::OpaqueReturnTypeParent, u64::from(parent.0))?;
            self.node_add_child(visited, parent_node)?;
            return Ok(());
        }
        if kind == Kind::Function || kind == Kind::Variable || kind == Kind::Subscript {
            return Ok(());
        }
        let count = self.tree.num_children(visited)?;
        for i in 0..count {
            let child = self.tree.child(visited, i)?;
            self.set_parent_for_opaque_return_type_nodes(Some(parent), child)?;
        }
        Ok(())
    }

    fn demangle_plain_function(&mut self) -> R {
        let gen_sig = self.pop_node_kind(Kind::DependentGenericSignature)?;
        let mut ty = self.pop_function_type(Kind::FunctionType, false)?;
        let label_list = self.pop_function_param_labels(ty)?;
        if gen_sig.is_some() {
            let generic = self.create_with_children(Kind::DependentGenericType, &[gen_sig, ty])?;
            ty = self.create_type(generic)?;
        }
        let name = self.pop_node_if(is_decl_name)?;
        let ctx = self.pop_context()?;
        let result = if label_list.is_some() {
            self.create_with_children(Kind::Function, &[ctx, name, label_list, ty])?
        } else {
            self.create_with_children(Kind::Function, &[ctx, name, ty])?
        };
        self.set_parent_for_opaque_return_type_nodes(result, ty)
    }
}

// ---- function types, tuples, protocols, bound generics --------------------

impl<'a> Demangler<'a> {
    /// `isProtocolNode`: looks through `Type` wrappers.
    fn is_protocol_node(&mut self, node: Id) -> Result<bool, Stop> {
        let mut node = node;
        loop {
            self.meter.tick()?;
            match self.kind_of(node)? {
                Kind::Type => node = self.tree.child_req(node, 0)?,
                Kind::Protocol
                | Kind::ProtocolSymbolicReference
                | Kind::ObjectiveCProtocolSymbolicReference => return Ok(true),
                _ => return Ok(false),
            }
        }
    }

    fn pop_function_type(&mut self, kind: Kind, has_clang_type: bool) -> R {
        let func_type = self.create_node(kind)?;
        let mut clang_type = None;
        if has_clang_type {
            clang_type = self.demangle_clang_type()?;
        }
        self.add_child(Some(func_type), clang_type)?;
        for k in [
            Kind::SelfLifetimeDependence,
            Kind::GlobalActorFunctionType,
            Kind::IsolatedAnyFunctionType,
            Kind::SendingResultFunctionType,
            Kind::DifferentiableFunctionType,
        ] {
            let popped = self.pop_node_kind(k)?;
            self.add_child(Some(func_type), popped)?;
        }
        let throws =
            self.pop_node_if(|k| k == Kind::ThrowsAnnotation || k == Kind::TypedThrowsAnnotation)?;
        self.add_child(Some(func_type), throws)?;
        for k in [Kind::ConcurrentFunctionType, Kind::AsyncAnnotation] {
            let popped = self.pop_node_kind(k)?;
            self.add_child(Some(func_type), popped)?;
        }
        let params = self.pop_function_params(Kind::ArgumentTuple)?;
        let func_type = self.add_child(Some(func_type), params)?;
        let returns = self.pop_function_params(Kind::ReturnType)?;
        let func_type = self.add_child(func_type, returns)?;
        self.create_type(func_type)
    }

    fn pop_function_params(&mut self, kind: Kind) -> R {
        let params_type = if self.pop_node_kind(Kind::EmptyList)?.is_some() {
            let tuple = self.create_node(Kind::Tuple)?;
            self.create_type(Some(tuple))?
        } else {
            self.pop_node_kind(Kind::Type)?
        };
        self.create_with_child(kind, params_type)
    }

    /// `popFunctionParamLabels` for the `$s` mangling (`IsOldFunctionTypeMangling`
    /// is false).
    fn pop_function_param_labels(&mut self, ty: N) -> R {
        if self.pop_node_kind(Kind::EmptyList)?.is_some() {
            return Ok(Some(self.create_node(Kind::LabelList)?));
        }
        let Some(ty) = ty else {
            return Ok(None);
        };
        if self.kind_of(ty)? != Kind::Type {
            return Ok(None);
        }
        let mut func_type = self.tree.first_child_req(ty)?;
        if self.kind_of(func_type)? == Kind::DependentGenericType {
            let second = self.tree.child_req(func_type, 1)?;
            func_type = self.tree.first_child_req(second)?;
        }
        let func_kind = self.kind_of(func_type)?;
        if func_kind != Kind::FunctionType && func_kind != Kind::NoEscapeFunctionType {
            return Ok(None);
        }
        let mut first_child_idx = 0usize;
        let skips: [&[Kind]; 9] = [
            &[Kind::SelfLifetimeDependence],
            &[Kind::GlobalActorFunctionType],
            &[Kind::IsolatedAnyFunctionType],
            &[Kind::SendingResultFunctionType],
            &[Kind::DifferentiableFunctionType],
            &[Kind::ThrowsAnnotation, Kind::TypedThrowsAnnotation],
            &[Kind::ConcurrentFunctionType],
            &[Kind::AsyncAnnotation],
            &[Kind::ParamLifetimeDependence],
        ];
        for skip in skips {
            let child = self.tree.child_req(func_type, first_child_idx)?;
            if skip.contains(&self.kind_of(child)?) {
                first_child_idx = first_child_idx.saturating_add(1);
            }
        }
        let parameter_type = self.tree.child_req(func_type, first_child_idx)?;
        if self.kind_of(parameter_type)? != Kind::ArgumentTuple {
            return Err(Stop::Malformed);
        }
        let params_type = self.tree.first_child_req(parameter_type)?;
        if self.kind_of(params_type)? != Kind::Type {
            return Err(Stop::Malformed);
        }
        let params = self.tree.first_child_req(params_type)?;
        let num_params = if self.kind_of(params)? == Kind::Tuple {
            self.tree.num_children(params)?
        } else {
            1
        };
        if num_params == 0 {
            return Ok(None);
        }
        let label_list = self.create_node(Kind::LabelList)?;
        let mut has_labels = false;
        for _ in 0..num_params {
            self.meter.tick()?;
            let Some(label) = self.pop_node()? else {
                return Ok(None);
            };
            let label_kind = self.kind_of(label)?;
            if label_kind != Kind::Identifier && label_kind != Kind::FirstElementMarker {
                return Ok(None);
            }
            self.node_add_child(label_list, label)?;
            has_labels |= label_kind != Kind::FirstElementMarker;
        }
        if !has_labels {
            return Ok(Some(self.create_node(Kind::LabelList)?));
        }
        self.tree.reverse_children(label_list, 0)?;
        Ok(Some(label_list))
    }

    fn pop_tuple(&mut self) -> R {
        let root = self.create_node(Kind::Tuple)?;
        if self.pop_node_kind(Kind::EmptyList)?.is_none() {
            loop {
                let first_elem = self.pop_node_kind(Kind::FirstElementMarker)?.is_some();
                let tuple_elmt = self.create_node(Kind::TupleElement)?;
                let variadic = self.pop_node_kind(Kind::VariadicMarker)?;
                self.add_child(Some(tuple_elmt), variadic)?;
                if let Some(ident) = self.pop_node_kind(Kind::Identifier)? {
                    let text = self.tree.text(ident)?.to_owned();
                    let name = self.create_node_text(Kind::TupleElementName, &text)?;
                    self.node_add_child(tuple_elmt, name)?;
                }
                let Some(ty) = self.pop_node_kind(Kind::Type)? else {
                    return Ok(None);
                };
                self.node_add_child(tuple_elmt, ty)?;
                self.node_add_child(root, tuple_elmt)?;
                if first_elem {
                    break;
                }
            }
            self.tree.reverse_children(root, 0)?;
        }
        self.create_type(Some(root))
    }

    /// The loop shared by `popPack`, `popSILPack`, `popTypeList`: types until a
    /// first-element marker.
    fn pop_types_into(&mut self, root: Id) -> Result<bool, Stop> {
        if self.pop_node_kind(Kind::EmptyList)?.is_none() {
            loop {
                let first_elem = self.pop_node_kind(Kind::FirstElementMarker)?.is_some();
                let Some(ty) = self.pop_node_kind(Kind::Type)? else {
                    return Ok(false);
                };
                self.node_add_child(root, ty)?;
                if first_elem {
                    break;
                }
            }
            self.tree.reverse_children(root, 0)?;
        }
        Ok(true)
    }

    fn pop_pack(&mut self) -> R {
        let root = self.create_node(Kind::Pack)?;
        if !self.pop_types_into(root)? {
            return Ok(None);
        }
        self.create_type(Some(root))
    }

    fn pop_sil_pack(&mut self) -> R {
        let root = match self.next_char() {
            b'd' => self.create_node(Kind::SILPackDirect)?,
            b'i' => self.create_node(Kind::SILPackIndirect)?,
            _ => return Ok(None),
        };
        if !self.pop_types_into(root)? {
            return Ok(None);
        }
        self.create_type(Some(root))
    }

    fn pop_type_list(&mut self) -> R {
        let root = self.create_node(Kind::TypeList)?;
        if !self.pop_types_into(root)? {
            return Ok(None);
        }
        Ok(Some(root))
    }

    fn pop_protocol(&mut self) -> R {
        if let Some(ty) = self.pop_node_kind(Kind::Type)? {
            if self.tree.num_children(ty)? < 1 {
                return Ok(None);
            }
            if !self.is_protocol_node(ty)? {
                return Ok(None);
            }
            return Ok(Some(ty));
        }
        if let Some(symbolic) = self.pop_node_kind(Kind::ProtocolSymbolicReference)? {
            return Ok(Some(symbolic));
        }
        if let Some(symbolic) = self.pop_node_kind(Kind::ObjectiveCProtocolSymbolicReference)? {
            return Ok(Some(symbolic));
        }
        let name = self.pop_node_if(is_decl_name)?;
        let ctx = self.pop_context()?;
        let proto = self.create_with_children(Kind::Protocol, &[ctx, name])?;
        self.create_type(proto)
    }

    fn pop_any_protocol_conformance_list(&mut self) -> R {
        let list = self.create_node(Kind::AnyProtocolConformanceList)?;
        if self.pop_node_kind(Kind::EmptyList)?.is_none() {
            loop {
                let first_elem = self.pop_node_kind(Kind::FirstElementMarker)?.is_some();
                let Some(conformance) = self.pop_any_protocol_conformance()? else {
                    return Ok(None);
                };
                self.node_add_child(list, conformance)?;
                if first_elem {
                    break;
                }
            }
            self.tree.reverse_children(list, 0)?;
        }
        Ok(Some(list))
    }

    fn pop_any_protocol_conformance(&mut self) -> R {
        self.pop_node_if(|k| {
            matches!(
                k,
                Kind::ConcreteProtocolConformance
                    | Kind::PackProtocolConformance
                    | Kind::DependentProtocolConformanceRoot
                    | Kind::DependentProtocolConformanceInherited
                    | Kind::DependentProtocolConformanceAssociated
            )
        })
    }

    fn demangle_retroactive_protocol_conformance_ref(&mut self) -> R {
        let module = self.pop_module()?;
        let proto = self.pop_protocol()?;
        self.create_with_children(Kind::ProtocolConformanceRefInOtherModule, &[proto, module])
    }

    fn demangle_concrete_protocol_conformance(&mut self) -> R {
        let conditional = self.pop_any_protocol_conformance_list()?;
        let mut conformance_ref = self.pop_node_kind(Kind::ProtocolConformanceRefInTypeModule)?;
        if conformance_ref.is_none() {
            conformance_ref = self.pop_node_kind(Kind::ProtocolConformanceRefInProtocolModule)?;
        }
        if conformance_ref.is_none() {
            conformance_ref = self.demangle_retroactive_protocol_conformance_ref()?;
        }
        let ty = self.pop_node_kind(Kind::Type)?;
        self.create_with_children(
            Kind::ConcreteProtocolConformance,
            &[ty, conformance_ref, conditional],
        )
    }

    fn demangle_pack_protocol_conformance(&mut self) -> R {
        let list = self.pop_any_protocol_conformance_list()?;
        self.create_with_child(Kind::PackProtocolConformance, list)
    }

    fn pop_dependent_protocol_conformance(&mut self) -> R {
        self.pop_node_if(|k| {
            matches!(
                k,
                Kind::DependentProtocolConformanceRoot
                    | Kind::DependentProtocolConformanceInherited
                    | Kind::DependentProtocolConformanceAssociated
            )
        })
    }

    fn demangle_dependent_protocol_conformance_root(&mut self) -> R {
        let index = self.demangle_dependent_conformance_index()?;
        let protocol = self.pop_protocol()?;
        let dependent_type = self.pop_node_kind(Kind::Type)?;
        self.create_with_children(
            Kind::DependentProtocolConformanceRoot,
            &[dependent_type, protocol, index],
        )
    }

    fn demangle_dependent_protocol_conformance_inherited(&mut self) -> R {
        let index = self.demangle_dependent_conformance_index()?;
        let protocol = self.pop_protocol()?;
        let nested = self.pop_dependent_protocol_conformance()?;
        self.create_with_children(
            Kind::DependentProtocolConformanceInherited,
            &[nested, protocol, index],
        )
    }

    fn pop_dependent_associated_conformance(&mut self) -> R {
        let protocol = self.pop_protocol()?;
        let dependent_type = self.pop_node_kind(Kind::Type)?;
        self.create_with_children(
            Kind::DependentAssociatedConformance,
            &[dependent_type, protocol],
        )
    }

    fn demangle_dependent_protocol_conformance_associated(&mut self) -> R {
        let index = self.demangle_dependent_conformance_index()?;
        let associated = self.pop_dependent_associated_conformance()?;
        let nested = self.pop_dependent_protocol_conformance()?;
        self.create_with_children(
            Kind::DependentProtocolConformanceAssociated,
            &[nested, associated, index],
        )
    }

    fn demangle_dependent_conformance_index(&mut self) -> R {
        let index = self.demangle_index();
        if index <= 0 {
            return Ok(None);
        }
        if index == 1 {
            return Ok(Some(self.create_node(Kind::UnknownIndex)?));
        }
        let value = u64::from((index as u32).wrapping_sub(2));
        Ok(Some(self.create_node_index(Kind::Index, value)?))
    }

    fn demangle_retroactive_conformance(&mut self) -> R {
        let index = self.demangle_index_as_node()?;
        let conformance = self.pop_any_protocol_conformance()?;
        self.create_with_children(Kind::RetroactiveConformance, &[index, conformance])
    }

    fn pop_retroactive_conformances(&mut self) -> R {
        let mut conformances: N = None;
        while let Some(conformance) = self.pop_node_kind(Kind::RetroactiveConformance)? {
            let list = match conformances {
                Some(list) => list,
                None => self.create_node(Kind::TypeList)?,
            };
            conformances = Some(list);
            self.node_add_child(list, conformance)?;
        }
        if let Some(list) = conformances {
            self.tree.reverse_children(list, 0)?;
        }
        Ok(conformances)
    }

    /// `demangleBoundGenerics`: the type lists and the retroactive conformances,
    /// or `None` for the C++ `false`.
    fn demangle_bound_generics(&mut self) -> Result<Option<(Vec<Id>, N)>, Stop> {
        let retroactive = self.pop_retroactive_conformances()?;
        let mut type_list_list: Vec<Id> = Vec::new();
        loop {
            let list = self.create_node(Kind::TypeList)?;
            self.meter.tick()?;
            type_list_list.push(list);
            while let Some(ty) = self.pop_node_kind(Kind::Type)? {
                self.node_add_child(list, ty)?;
            }
            self.tree.reverse_children(list, 0)?;
            if self.pop_node_kind(Kind::EmptyList)?.is_some() {
                break;
            }
            if self.pop_node_kind(Kind::FirstElementMarker)?.is_none() {
                return Ok(None);
            }
        }
        Ok(Some((type_list_list, retroactive)))
    }

    fn demangle_bound_generic_type(&mut self) -> R {
        let Some((type_lists, retroactive)) = self.demangle_bound_generics()? else {
            return Ok(None);
        };
        let Some(nominal) = self.pop_type_and_get_any_generic()? else {
            return Ok(None);
        };
        let Some(bound) = self.demangle_bound_generic_args(Some(nominal), &type_lists, 0)? else {
            return Ok(None);
        };
        self.add_child(Some(bound), retroactive)?;
        let nty = self.create_type(Some(bound))?;
        self.add_substitution(nty)?;
        Ok(nty)
    }

    fn demangle_bound_generic_args(
        &mut self,
        nominal: N,
        type_lists: &[Id],
        type_list_idx: usize,
    ) -> R {
        self.meter.enter()?;
        let result = self.demangle_bound_generic_args_inner(nominal, type_lists, type_list_idx);
        self.meter.leave();
        result
    }

    fn demangle_bound_generic_args_inner(
        &mut self,
        nominal: N,
        type_lists: &[Id],
        mut type_list_idx: usize,
    ) -> R {
        let Some(mut nominal) = nominal else {
            return Ok(None);
        };
        if type_list_idx >= type_lists.len() {
            return Ok(None);
        }
        let nominal_kind = self.kind_of(nominal)?;
        if nominal_kind == Kind::TypeSymbolicReference
            || nominal_kind == Kind::ProtocolSymbolicReference
        {
            // Symbolic references are never created: the resolver is null.
            return Err(Stop::Unsupported);
        }
        if self.tree.num_children(nominal)? == 0 {
            return Ok(None);
        }
        let context = self.tree.first_child_req(nominal)?;
        let consumes_generic_args = node_consumes_generic_args(nominal_kind);
        let args = *type_lists.get(type_list_idx).ok_or(Stop::Malformed)?;
        if consumes_generic_args {
            type_list_idx = type_list_idx.saturating_add(1);
        }
        if type_list_idx < type_lists.len() {
            let bound_parent;
            if self.kind_of(context)? == Kind::Extension {
                let second = self.tree.child(context, 1)?;
                let inner = self.demangle_bound_generic_args(second, type_lists, type_list_idx)?;
                let first = self.tree.first_child(context)?;
                bound_parent = self.create_with_children(Kind::Extension, &[first, inner])?;
                if self.tree.num_children(context)? == 3 {
                    let third = self.tree.child(context, 2)?;
                    self.add_child(bound_parent, third)?;
                }
            } else {
                bound_parent =
                    self.demangle_bound_generic_args(Some(context), type_lists, type_list_idx)?;
            }
            let new_nominal = self.create_with_child(nominal_kind, bound_parent)?;
            let Some(new_nominal) = new_nominal else {
                return Ok(None);
            };
            let count = self.tree.num_children(nominal)?;
            for idx in 1..count {
                let child = self.tree.child(nominal, idx)?;
                self.add_child(Some(new_nominal), child)?;
            }
            nominal = new_nominal;
        }
        if !consumes_generic_args {
            return Ok(Some(nominal));
        }
        if self.tree.num_children(args)? == 0 {
            return Ok(Some(nominal));
        }
        let kind = match self.kind_of(nominal)? {
            Kind::Class => Kind::BoundGenericClass,
            Kind::Structure => Kind::BoundGenericStructure,
            Kind::Enum => Kind::BoundGenericEnum,
            Kind::Protocol => Kind::BoundGenericProtocol,
            Kind::OtherNominalType => Kind::BoundGenericOtherNominalType,
            Kind::TypeAlias => Kind::BoundGenericTypeAlias,
            Kind::Function | Kind::Constructor => {
                return self.create_with_children(
                    Kind::BoundGenericFunction,
                    &[Some(nominal), Some(args)],
                );
            }
            _ => return Ok(None),
        };
        let ty = self.create_type(Some(nominal))?;
        self.create_with_children(kind, &[ty, Some(args)])
    }

    // ---- SIL function types -----------------------------------------------

    fn demangle_impl_param_convention(&mut self, conv_kind: Kind) -> R {
        let attr = match self.next_char() {
            b'i' => "@in",
            b'c' => "@in_constant",
            b'l' => "@inout",
            b'b' => "@inout_aliasable",
            b'n' => "@in_guaranteed",
            b'x' => "@owned",
            b'g' => "@guaranteed",
            b'e' => "@deallocating",
            b'y' => "@unowned",
            b'v' => "@pack_owned",
            b'p' => "@pack_guaranteed",
            b'm' => "@pack_inout",
            _ => {
                self.push_back()?;
                return Ok(None);
            }
        };
        let convention = self.create_node_text(Kind::ImplConvention, attr)?;
        self.create_with_child(conv_kind, Some(convention))
    }

    fn demangle_impl_result_convention(&mut self, conv_kind: Kind) -> R {
        let attr = match self.next_char() {
            b'r' => "@out",
            b'o' => "@owned",
            b'd' => "@unowned",
            b'u' => "@unowned_inner_pointer",
            b'a' => "@autoreleased",
            b'k' => "@pack_out",
            _ => {
                self.push_back()?;
                return Ok(None);
            }
        };
        let convention = self.create_node_text(Kind::ImplConvention, attr)?;
        self.create_with_child(conv_kind, Some(convention))
    }

    fn demangle_impl_parameter_sending(&mut self) -> R {
        if !self.next_if(b'T') {
            return Ok(None);
        }
        Ok(Some(
            self.create_node_text(Kind::ImplParameterSending, "sending")?,
        ))
    }

    fn demangle_impl_parameter_result_differentiability(&mut self) -> R {
        let attr = if self.next_if(b'w') {
            "@noDerivative"
        } else {
            ""
        };
        Ok(Some(self.create_node_text(
            Kind::ImplParameterResultDifferentiability,
            attr,
        )?))
    }

    fn demangle_clang_type(&mut self) -> R {
        let num_chars = self.demangle_natural();
        if num_chars <= 0 {
            return Ok(None);
        }
        let num_chars = num_chars as usize;
        let end = match self.pos.checked_add(num_chars) {
            Some(end) if end <= self.text.len() => end,
            _ => return Ok(None),
        };
        let slice = self.text.get(self.pos..end).ok_or(Stop::Malformed)?;
        self.pos = end;
        Ok(Some(self.create_node_bytes(Kind::ClangType, slice)?))
    }

    fn demangle_impl_function_type(&mut self) -> R {
        let ty = self.create_node(Kind::ImplFunctionType)?;
        if self.next_if(b's') {
            let Some((substitutions, retro)) = self.demangle_bound_generics()? else {
                return Ok(None);
            };
            let Some(sig) = self.pop_node_kind(Kind::DependentGenericSignature)? else {
                return Ok(None);
            };
            let subs_node = self.create_node(Kind::ImplPatternSubstitutions)?;
            self.node_add_child(subs_node, sig)?;
            if substitutions.len() != 1 {
                return Err(Stop::Malformed);
            }
            let first = *substitutions.first().ok_or(Stop::Malformed)?;
            self.node_add_child(subs_node, first)?;
            if let Some(retro) = retro {
                self.node_add_child(subs_node, retro)?;
            }
            self.node_add_child(ty, subs_node)?;
        }
        if self.next_if(b'I') {
            let Some((substitutions, retro)) = self.demangle_bound_generics()? else {
                return Ok(None);
            };
            let subs_node = self.create_node(Kind::ImplInvocationSubstitutions)?;
            if substitutions.len() != 1 {
                return Ok(None);
            }
            let first = *substitutions.first().ok_or(Stop::Malformed)?;
            self.node_add_child(subs_node, first)?;
            if let Some(retro) = retro {
                self.node_add_child(subs_node, retro)?;
            }
            self.node_add_child(ty, subs_node)?;
        }
        let mut gen_sig = self.pop_node_kind(Kind::DependentGenericSignature)?;
        if gen_sig.is_some() && self.next_if(b'P') {
            gen_sig = self.change_kind(gen_sig, Kind::DependentPseudogenericSignature)?;
        }
        if self.next_if(b'e') {
            let node = self.create_node(Kind::ImplEscaping)?;
            self.node_add_child(ty, node)?;
        }
        if self.next_if(b'A') {
            let node = self.create_node(Kind::ImplErasedIsolation)?;
            self.node_add_child(ty, node)?;
        }
        if matches!(self.peek_char(), b'd' | b'l' | b'f' | b'r') {
            let c = self.next_char();
            let node = self.create_node_index(Kind::ImplDifferentiabilityKind, u64::from(c))?;
            self.node_add_child(ty, node)?;
        }
        let c_attr = match self.next_char() {
            b'y' => "@callee_unowned",
            b'g' => "@callee_guaranteed",
            b'x' => "@callee_owned",
            b't' => "@convention(thin)",
            _ => return Ok(None),
        };
        let node = self.create_node_text(Kind::ImplConvention, c_attr)?;
        self.node_add_child(ty, node)?;
        let mut f_conv: Option<&str> = None;
        let mut has_clang_type = false;
        match self.next_char() {
            b'B' => f_conv = Some("block"),
            b'C' => f_conv = Some("c"),
            b'z' => match self.next_char() {
                b'B' => {
                    has_clang_type = true;
                    f_conv = Some("block");
                }
                b'C' => {
                    has_clang_type = true;
                    f_conv = Some("c");
                }
                _ => {
                    self.push_back()?;
                    self.push_back()?;
                }
            },
            b'M' => f_conv = Some("method"),
            b'O' => f_conv = Some("objc_method"),
            b'K' => f_conv = Some("closure"),
            b'W' => f_conv = Some("witness_method"),
            _ => self.push_back()?,
        }
        if let Some(f_conv) = f_conv {
            let attr_node = self.create_node(Kind::ImplFunctionConvention)?;
            let name = self.create_node_text(Kind::ImplFunctionConventionName, f_conv)?;
            self.node_add_child(attr_node, name)?;
            if has_clang_type {
                let clang = self.demangle_clang_type()?;
                self.add_child(Some(attr_node), clang)?;
            }
            self.node_add_child(ty, attr_node)?;
        }
        let coro_attr = if self.next_if(b'A') {
            Some("@yield_once")
        } else if self.next_if(b'G') {
            Some("@yield_many")
        } else {
            None
        };
        if let Some(attr) = coro_attr {
            let node = self.create_node_text(Kind::ImplFunctionAttribute, attr)?;
            self.node_add_child(ty, node)?;
        }
        if self.next_if(b'h') {
            let node = self.create_node_text(Kind::ImplFunctionAttribute, "@Sendable")?;
            self.node_add_child(ty, node)?;
        }
        if self.next_if(b'H') {
            let node = self.create_node_text(Kind::ImplFunctionAttribute, "@async")?;
            self.node_add_child(ty, node)?;
        }
        self.add_child(Some(ty), gen_sig)?;
        let mut num_types_to_add: usize = 0;
        while let Some(param) = self.demangle_impl_param_convention(Kind::ImplParameter)? {
            self.meter.tick()?;
            self.node_add_child(ty, param)?;
            if let Some(diff) = self.demangle_impl_parameter_result_differentiability()? {
                self.node_add_child(param, diff)?;
            }
            if let Some(sending) = self.demangle_impl_parameter_sending()? {
                self.node_add_child(param, sending)?;
            }
            num_types_to_add = num_types_to_add.saturating_add(1);
        }
        if self.next_if(b'T') {
            let node = self.create_node(Kind::ImplSendingResult)?;
            self.node_add_child(ty, node)?;
        }
        while let Some(result) = self.demangle_impl_result_convention(Kind::ImplResult)? {
            self.meter.tick()?;
            self.node_add_child(ty, result)?;
            if let Some(diff) = self.demangle_impl_parameter_result_differentiability()? {
                self.node_add_child(result, diff)?;
            }
            num_types_to_add = num_types_to_add.saturating_add(1);
        }
        while self.next_if(b'Y') {
            self.meter.tick()?;
            let Some(yield_result) = self.demangle_impl_param_convention(Kind::ImplYield)? else {
                return Ok(None);
            };
            self.node_add_child(ty, yield_result)?;
            num_types_to_add = num_types_to_add.saturating_add(1);
        }
        if self.next_if(b'z') {
            let Some(error_result) = self.demangle_impl_result_convention(Kind::ImplErrorResult)?
            else {
                return Ok(None);
            };
            self.node_add_child(ty, error_result)?;
            num_types_to_add = num_types_to_add.saturating_add(1);
        }
        if !self.next_if(b'_') {
            return Ok(None);
        }
        for idx in 0..num_types_to_add {
            self.meter.tick()?;
            let Some(conv_ty) = self.pop_node_kind(Kind::Type)? else {
                return Ok(None);
            };
            let n = self.tree.num_children(ty)?;
            let pos = n.wrapping_sub(idx).wrapping_sub(1);
            let target = self.tree.child_req(ty, pos)?;
            self.node_add_child(target, conv_ty)?;
        }
        self.create_type(Some(ty))
    }

    fn demangle_metatype(&mut self) -> R {
        match self.next_char() {
            b'a' => self.create_with_popped_type(Kind::TypeMetadataAccessFunction),
            b'A' => {
                let conformance = self.pop_protocol_conformance()?;
                self.create_with_child(Kind::ReflectionMetadataAssocTypeDescriptor, conformance)
            }
            b'b' => self.create_with_popped_type(
                Kind::CanonicalSpecializedGenericTypeMetadataAccessFunction,
            ),
            b'B' => {
                let ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_child(Kind::ReflectionMetadataBuiltinDescriptor, ty)
            }
            b'c' => {
                let conformance = self.pop_protocol_conformance()?;
                self.create_with_child(Kind::ProtocolConformanceDescriptor, conformance)
            }
            b'C' => {
                let Some(ty) = self.pop_node_kind(Kind::Type)? else {
                    return Ok(None);
                };
                let child = self.tree.child_req(ty, 0)?;
                if !is_any_generic(self.kind_of(child)?) {
                    return Ok(None);
                }
                self.create_with_child(Kind::ReflectionMetadataSuperclassDescriptor, Some(child))
            }
            b'D' => self.create_with_popped_type(Kind::TypeMetadataDemanglingCache),
            b'f' => self.create_with_popped_type(Kind::FullTypeMetadata),
            b'F' => {
                let ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_child(Kind::ReflectionMetadataFieldDescriptor, ty)
            }
            b'g' => {
                let node = self.pop_node()?;
                self.create_with_child(Kind::OpaqueTypeDescriptorAccessor, node)
            }
            b'h' => {
                let node = self.pop_node()?;
                self.create_with_child(Kind::OpaqueTypeDescriptorAccessorImpl, node)
            }
            b'i' => self.create_with_popped_type(Kind::TypeMetadataInstantiationFunction),
            b'I' => self.create_with_popped_type(Kind::TypeMetadataInstantiationCache),
            b'j' => {
                let node = self.pop_node()?;
                self.create_with_child(Kind::OpaqueTypeDescriptorAccessorKey, node)
            }
            b'J' => {
                let node = self.pop_node()?;
                self.create_with_child(Kind::NoncanonicalSpecializedGenericTypeMetadataCache, node)
            }
            b'k' => {
                let node = self.pop_node()?;
                self.create_with_child(Kind::OpaqueTypeDescriptorAccessorVar, node)
            }
            b'K' => {
                let node = self.pop_node()?;
                self.create_with_child(Kind::MetadataInstantiationCache, node)
            }
            b'l' => self.create_with_popped_type(Kind::TypeMetadataSingletonInitializationCache),
            b'L' => self.create_with_popped_type(Kind::TypeMetadataLazyCache),
            b'm' => self.create_with_popped_type(Kind::Metaclass),
            b'M' => self.create_with_popped_type(Kind::CanonicalSpecializedGenericMetaclass),
            b'n' => self.create_with_popped_type(Kind::NominalTypeDescriptor),
            b'N' => self.create_with_popped_type(Kind::NoncanonicalSpecializedGenericTypeMetadata),
            b'o' => self.create_with_popped_type(Kind::ClassMetadataBaseOffset),
            b'p' => {
                let proto = self.pop_protocol()?;
                self.create_with_child(Kind::ProtocolDescriptor, proto)
            }
            b'P' => self.create_with_popped_type(Kind::GenericTypeMetadataPattern),
            b'q' => {
                let node = self.pop_node()?;
                self.create_with_child(Kind::Uniquable, node)
            }
            b'Q' => {
                let node = self.pop_node()?;
                self.create_with_child(Kind::OpaqueTypeDescriptor, node)
            }
            b'r' => self.create_with_popped_type(Kind::TypeMetadataCompletionFunction),
            b's' => self.create_with_popped_type(Kind::ObjCResilientClassStub),
            b'S' => {
                let proto = self.pop_protocol()?;
                self.create_with_child(Kind::ProtocolSelfConformanceDescriptor, proto)
            }
            b't' => self.create_with_popped_type(Kind::FullObjCResilientClassStub),
            b'u' => self.create_with_popped_type(Kind::MethodLookupFunction),
            b'U' => self.create_with_popped_type(Kind::ObjCMetadataUpdateFunction),
            b'V' => {
                let entity = self.pop_node_if(is_entity)?;
                self.create_with_child(Kind::PropertyDescriptor, entity)
            }
            b'X' => self.demangle_private_context_descriptor(),
            b'z' => self
                .create_with_popped_type(Kind::CanonicalPrespecializedGenericTypeCachingOnceToken),
            _ => Ok(None),
        }
    }

    fn demangle_private_context_descriptor(&mut self) -> R {
        match self.next_char() {
            b'E' => {
                let Some(extension) = self.pop_context()? else {
                    return Ok(None);
                };
                self.create_with_child(Kind::ExtensionDescriptor, Some(extension))
            }
            b'M' => {
                let Some(module) = self.pop_module()? else {
                    return Ok(None);
                };
                self.create_with_child(Kind::ModuleDescriptor, Some(module))
            }
            b'Y' => {
                let Some(discriminator) = self.pop_node()? else {
                    return Ok(None);
                };
                let Some(context) = self.pop_context()? else {
                    return Ok(None);
                };
                let node = self.create_node(Kind::AnonymousDescriptor)?;
                self.node_add_child(node, context)?;
                self.node_add_child(node, discriminator)?;
                Ok(Some(node))
            }
            b'X' => {
                let Some(context) = self.pop_context()? else {
                    return Ok(None);
                };
                self.create_with_child(Kind::AnonymousDescriptor, Some(context))
            }
            b'A' => {
                let Some(path) = self.pop_assoc_type_path()? else {
                    return Ok(None);
                };
                let Some(base) = self.pop_node_kind(Kind::Type)? else {
                    return Ok(None);
                };
                self.create_with_children(
                    Kind::AssociatedTypeGenericParamRef,
                    &[Some(base), Some(path)],
                )
            }
            _ => Ok(None),
        }
    }

    fn demangle_archetype(&mut self) -> R {
        match self.next_char() {
            b'a' => {
                let ident = self.pop_node_kind(Kind::Identifier)?;
                let archetype = self.pop_type_and_get_child()?;
                let assoc =
                    self.create_with_children(Kind::AssociatedTypeRef, &[archetype, ident])?;
                let assoc_ty = self.create_type(assoc)?;
                self.add_substitution(assoc_ty)?;
                Ok(assoc_ty)
            }
            b'O' => {
                let defining_context = self.pop_context()?;
                self.create_with_child(Kind::OpaqueReturnTypeOf, defining_context)
            }
            b'o' => {
                let index = self.demangle_index();
                let Some((bound_generic_args, retroactive)) = self.demangle_bound_generics()?
                else {
                    return Ok(None);
                };
                let Some(name) = self.pop_node()? else {
                    return Ok(None);
                };
                let index_node = self.create_node_index(Kind::Index, i64::from(index) as u64)?;
                let Some(opaque) =
                    self.create_with_children(Kind::OpaqueType, &[Some(name), Some(index_node)])?
                else {
                    return Ok(None);
                };
                let bound_generics = self.create_node(Kind::TypeList)?;
                for &arg in bound_generic_args.iter().rev() {
                    self.node_add_child(bound_generics, arg)?;
                }
                self.node_add_child(opaque, bound_generics)?;
                if let Some(retro) = retroactive {
                    self.node_add_child(opaque, retro)?;
                }
                let opaque_ty = self.create_type(Some(opaque))?;
                self.add_substitution(opaque_ty)?;
                Ok(opaque_ty)
            }
            b'r' => {
                let node = self.create_node(Kind::OpaqueReturnType)?;
                self.create_type(Some(node))
            }
            b'R' => {
                let ordinal = self.demangle_index();
                if ordinal < 0 {
                    return Ok(None);
                }
                let index = self.create_node_index(Kind::OpaqueReturnTypeIndex, ordinal as u64)?;
                let node = self.create_with_child(Kind::OpaqueReturnType, Some(index))?;
                self.create_type(node)
            }
            b'x' => {
                let t = self.demangle_associated_type_simple(None)?;
                self.add_substitution(t)?;
                Ok(t)
            }
            b'X' => {
                let t = self.demangle_associated_type_compound(None)?;
                self.add_substitution(t)?;
                Ok(t)
            }
            b'y' => {
                let param = self.demangle_generic_param_index()?;
                let t = self.demangle_associated_type_simple(param)?;
                self.add_substitution(t)?;
                Ok(t)
            }
            b'Y' => {
                let param = self.demangle_generic_param_index()?;
                let t = self.demangle_associated_type_compound(param)?;
                self.add_substitution(t)?;
                Ok(t)
            }
            b'z' => {
                let param = self.get_dependent_generic_param_type(0, 0)?;
                let t = self.demangle_associated_type_simple(param)?;
                self.add_substitution(t)?;
                Ok(t)
            }
            b'Z' => {
                let param = self.get_dependent_generic_param_type(0, 0)?;
                let t = self.demangle_associated_type_compound(param)?;
                self.add_substitution(t)?;
                Ok(t)
            }
            b'p' => {
                let count_ty = self.pop_type_and_get_child()?;
                let pattern_ty = self.pop_type_and_get_child()?;
                let expansion =
                    self.create_with_children(Kind::PackExpansion, &[pattern_ty, count_ty])?;
                self.create_type(expansion)
            }
            b'e' => {
                let pack_ty = self.pop_type_and_get_child()?;
                let level = self.demangle_index();
                if level < 0 {
                    return Ok(None);
                }
                let level_node = self.create_node_index(Kind::PackElementLevel, level as u64)?;
                let element =
                    self.create_with_children(Kind::PackElement, &[pack_ty, Some(level_node)])?;
                self.create_type(element)
            }
            b'P' => self.pop_pack(),
            b'S' => self.pop_sil_pack(),
            _ => Ok(None),
        }
    }
}

// ---- associated types, protocol conformances, thunks --------------------------

impl<'a> Demangler<'a> {
    fn demangle_associated_type_simple(&mut self, base: N) -> R {
        let at_name = self.pop_assoc_type_name()?;
        let base_ty = match base {
            Some(base) => self.create_type(Some(base))?,
            None => self.pop_node_kind(Kind::Type)?,
        };
        let member = self.create_with_children(Kind::DependentMemberType, &[base_ty, at_name])?;
        self.create_type(member)
    }

    fn demangle_associated_type_compound(&mut self, base: N) -> R {
        let mut assoc_ty_names: Vec<Id> = Vec::new();
        loop {
            let first_elem = self.pop_node_kind(Kind::FirstElementMarker)?.is_some();
            let Some(assoc_ty_name) = self.pop_assoc_type_name()? else {
                return Ok(None);
            };
            self.meter.tick()?;
            assoc_ty_names.push(assoc_ty_name);
            if first_elem {
                break;
            }
        }
        let mut base_ty = match base {
            Some(base) => self.create_type(Some(base))?,
            None => self.pop_node_kind(Kind::Type)?,
        };
        while let Some(assoc_ty) = assoc_ty_names.pop() {
            self.meter.tick()?;
            let dep_ty = self.create_node(Kind::DependentMemberType)?;
            let dep_ty = self.add_child(Some(dep_ty), base_ty)?;
            let with_assoc = self.add_child(dep_ty, Some(assoc_ty))?;
            base_ty = self.create_type(with_assoc)?;
        }
        Ok(base_ty)
    }

    fn pop_assoc_type_name(&mut self) -> R {
        let mut proto = self.pop_node_kind(Kind::Type)?;
        if let Some(p) = proto
            && !self.is_protocol_node(p)?
        {
            return Ok(None);
        }
        if proto.is_none() {
            proto = self.pop_node_kind(Kind::ProtocolSymbolicReference)?;
        }
        if proto.is_none() {
            proto = self.pop_node_kind(Kind::ObjectiveCProtocolSymbolicReference)?;
        }
        let ident = self.pop_node_kind(Kind::Identifier)?;
        let assoc_ty = self.create_with_child(Kind::DependentAssociatedTypeRef, ident)?;
        self.add_child(assoc_ty, proto)?;
        Ok(assoc_ty)
    }

    fn pop_assoc_type_path(&mut self) -> R {
        let path = self.create_node(Kind::AssocTypePath)?;
        loop {
            let first_elem = self.pop_node_kind(Kind::FirstElementMarker)?.is_some();
            let Some(assoc_ty) = self.pop_assoc_type_name()? else {
                return Ok(None);
            };
            self.node_add_child(path, assoc_ty)?;
            if first_elem {
                break;
            }
        }
        self.tree.reverse_children(path, 0)?;
        Ok(Some(path))
    }

    fn get_dependent_generic_param_type(&mut self, depth: i32, index: i32) -> R {
        if depth < 0 || index < 0 {
            return Ok(None);
        }
        let param_ty = self.create_node(Kind::DependentGenericParamType)?;
        let depth_node = self.create_node_index(Kind::Index, depth as u64)?;
        self.node_add_child(param_ty, depth_node)?;
        let index_node = self.create_node_index(Kind::Index, index as u64)?;
        self.node_add_child(param_ty, index_node)?;
        Ok(Some(param_ty))
    }

    fn demangle_generic_param_index(&mut self) -> R {
        if self.next_if(b'd') {
            let depth = self.demangle_index().wrapping_add(1);
            let index = self.demangle_index();
            return self.get_dependent_generic_param_type(depth, index);
        }
        if self.next_if(b'z') {
            return self.get_dependent_generic_param_type(0, 0);
        }
        if self.next_if(b's') {
            return Ok(Some(self.create_node(Kind::ConstrainedExistentialSelf)?));
        }
        let index = self.demangle_index().wrapping_add(1);
        self.get_dependent_generic_param_type(0, index)
    }

    fn pop_protocol_conformance(&mut self) -> R {
        let gen_sig = self.pop_node_kind(Kind::DependentGenericSignature)?;
        let module = self.pop_module()?;
        let proto = self.pop_protocol()?;
        let mut ty = self.pop_node_kind(Kind::Type)?;
        let mut ident = None;
        if ty.is_none() {
            ident = self.pop_node_kind(Kind::Identifier)?;
            ty = self.pop_node_kind(Kind::Type)?;
        }
        if gen_sig.is_some() {
            let generic = self.create_with_children(Kind::DependentGenericType, &[gen_sig, ty])?;
            ty = self.create_type(generic)?;
        }
        let conf = self.create_with_children(Kind::ProtocolConformance, &[ty, proto, module])?;
        self.add_child(conf, ident)?;
        Ok(conf)
    }

    fn demangle_thunk_or_specialization(&mut self) -> R {
        let c = self.next_char();
        match c {
            b'c' => {
                let entity = self.pop_node_if(is_entity)?;
                self.create_with_child(Kind::CurryThunk, entity)
            }
            b'j' => {
                let entity = self.pop_node_if(is_entity)?;
                self.create_with_child(Kind::DispatchThunk, entity)
            }
            b'q' => {
                let entity = self.pop_node_if(is_entity)?;
                self.create_with_child(Kind::MethodDescriptor, entity)
            }
            b'o' => Ok(Some(self.create_node(Kind::ObjCAttribute)?)),
            b'O' => Ok(Some(self.create_node(Kind::NonObjCAttribute)?)),
            b'D' => Ok(Some(self.create_node(Kind::DynamicAttribute)?)),
            b'd' => Ok(Some(
                self.create_node(Kind::DirectMethodReferenceAttribute)?,
            )),
            b'E' => Ok(Some(self.create_node(Kind::DistributedThunk)?)),
            b'F' => Ok(Some(self.create_node(Kind::DistributedAccessor)?)),
            b'a' => Ok(Some(self.create_node(Kind::PartialApplyObjCForwarder)?)),
            b'A' => Ok(Some(self.create_node(Kind::PartialApplyForwarder)?)),
            b'm' => Ok(Some(self.create_node(Kind::MergedFunction)?)),
            b'X' => Ok(Some(
                self.create_node(Kind::DynamicallyReplaceableFunctionVar)?,
            )),
            b'x' => Ok(Some(
                self.create_node(Kind::DynamicallyReplaceableFunctionKey)?,
            )),
            b'I' => Ok(Some(
                self.create_node(Kind::DynamicallyReplaceableFunctionImpl)?,
            )),
            b'Y' | b'Q' => {
                let discriminator = self.demangle_index_as_node()?;
                let kind = if c == b'Q' {
                    Kind::AsyncAwaitResumePartialFunction
                } else {
                    Kind::AsyncSuspendResumePartialFunction
                };
                self.create_with_child(kind, discriminator)
            }
            b'C' => {
                let ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_child(Kind::CoroutineContinuationPrototype, ty)
            }
            b'z' | b'Z' => {
                let flag_mode = self.demangle_index_as_node()?;
                let sig = self.pop_node_kind(Kind::DependentGenericSignature)?;
                let result_type = self.pop_node_kind(Kind::Type)?;
                let impl_type = self.pop_node_kind(Kind::Type)?;
                let kind = if c == b'z' {
                    Kind::ObjCAsyncCompletionHandlerImpl
                } else {
                    Kind::PredefinedObjCAsyncCompletionHandlerImpl
                };
                let node = self.create_with_children(kind, &[impl_type, result_type, flag_mode])?;
                if sig.is_some() {
                    self.add_child(node, sig)?;
                }
                Ok(node)
            }
            b'V' => {
                let base = self.pop_node_if(is_entity)?;
                let derived = self.pop_node_if(is_entity)?;
                self.create_with_children(Kind::VTableThunk, &[derived, base])
            }
            b'W' => {
                let entity = self.pop_node_if(is_entity)?;
                let conf = self.pop_protocol_conformance()?;
                self.create_with_children(Kind::ProtocolWitness, &[conf, entity])
            }
            b'S' => {
                let entity = self.pop_node_if(is_entity)?;
                self.create_with_child(Kind::ProtocolSelfConformanceWitness, entity)
            }
            b'R' | b'r' | b'y' => {
                let kind = if c == b'R' {
                    Kind::ReabstractionThunkHelper
                } else if c == b'y' {
                    Kind::ReabstractionThunkHelperWithSelf
                } else {
                    Kind::ReabstractionThunk
                };
                let thunk = self.create_node(kind)?;
                if let Some(gen_sig) = self.pop_node_kind(Kind::DependentGenericSignature)? {
                    self.node_add_child(thunk, gen_sig)?;
                }
                if kind == Kind::ReabstractionThunkHelperWithSelf {
                    let ty = self.pop_node_kind(Kind::Type)?;
                    self.add_child(Some(thunk), ty)?;
                }
                let ty = self.pop_node_kind(Kind::Type)?;
                self.add_child(Some(thunk), ty)?;
                let ty = self.pop_node_kind(Kind::Type)?;
                self.add_child(Some(thunk), ty)?;
                Ok(Some(thunk))
            }
            b'g' => self.demangle_generic_specialization(Kind::GenericSpecialization),
            b'G' => {
                self.demangle_generic_specialization(Kind::GenericSpecializationNotReAbstracted)
            }
            b'B' => {
                self.demangle_generic_specialization(Kind::GenericSpecializationInResilienceDomain)
            }
            b's' => self.demangle_generic_specialization(Kind::GenericSpecializationPrespecialized),
            b'i' => self.demangle_generic_specialization(Kind::InlinedGenericFunction),
            b'p' => {
                let spec = self.demangle_spec_attributes(Kind::GenericPartialSpecialization)?;
                let ty = self.pop_node_kind(Kind::Type)?;
                let param = self.create_with_child(Kind::GenericSpecializationParam, ty)?;
                self.add_child(spec, param)
            }
            b'P' => {
                let spec = self
                    .demangle_spec_attributes(Kind::GenericPartialSpecializationNotReAbstracted)?;
                let ty = self.pop_node_kind(Kind::Type)?;
                let param = self.create_with_child(Kind::GenericSpecializationParam, ty)?;
                self.add_child(spec, param)
            }
            b'f' => self.demangle_function_specialization(),
            b'K' | b'k' => {
                let node_kind = if c == b'K' {
                    Kind::KeyPathGetterThunkHelper
                } else {
                    Kind::KeyPathSetterThunkHelper
                };
                let is_serialized = self.next_if(b'q');
                let mut types: Vec<Id> = Vec::new();
                let Some(mut node) = self.pop_node()? else {
                    return Ok(None);
                };
                if self.kind_of(node)? != Kind::Type {
                    return Ok(None);
                }
                let last: N;
                loop {
                    self.meter.tick()?;
                    types.push(node);
                    let next = self.pop_node()?;
                    match next {
                        Some(next) if self.kind_of(next)? == Kind::Type => node = next,
                        other => {
                            last = other;
                            break;
                        }
                    }
                }
                let Some(node) = last else {
                    return Ok(None);
                };
                let result = if self.kind_of(node)? == Kind::DependentGenericSignature {
                    let Some(decl) = self.pop_node()? else {
                        return Ok(None);
                    };
                    self.create_with_children(node_kind, &[Some(decl), Some(node)])?
                } else {
                    self.create_with_child(node_kind, Some(node))?
                };
                let result = result.ok_or(Stop::Malformed)?;
                for &ty in types.iter().rev() {
                    self.node_add_child(result, ty)?;
                }
                if is_serialized {
                    let node = self.create_node(Kind::IsSerialized)?;
                    self.node_add_child(result, node)?;
                }
                Ok(Some(result))
            }
            b'l' => {
                let Some(assoc_type_name) = self.pop_assoc_type_name()? else {
                    return Ok(None);
                };
                self.create_with_child(Kind::AssociatedTypeDescriptor, Some(assoc_type_name))
            }
            b'L' => {
                let proto = self.pop_protocol()?;
                self.create_with_child(Kind::ProtocolRequirementsBaseDescriptor, proto)
            }
            b'M' => {
                let name = self.pop_assoc_type_name()?;
                self.create_with_child(Kind::DefaultAssociatedTypeMetadataAccessor, name)
            }
            b'n' => {
                let requirement_ty = self.pop_protocol()?;
                let conforming_type = self.pop_assoc_type_path()?;
                let proto_ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_children(
                    Kind::AssociatedConformanceDescriptor,
                    &[proto_ty, conforming_type, requirement_ty],
                )
            }
            b'N' => {
                let requirement_ty = self.pop_protocol()?;
                let assoc_type_path = self.pop_assoc_type_path()?;
                let proto_ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_children(
                    Kind::DefaultAssociatedConformanceAccessor,
                    &[proto_ty, assoc_type_path, requirement_ty],
                )
            }
            b'b' => {
                let requirement_ty = self.pop_protocol()?;
                let proto_ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_children(
                    Kind::BaseConformanceDescriptor,
                    &[proto_ty, requirement_ty],
                )
            }
            b'H' | b'h' => {
                let node_kind = if c == b'H' {
                    Kind::KeyPathEqualsThunkHelper
                } else {
                    Kind::KeyPathHashThunkHelper
                };
                let is_serialized = self.next_if(b'q');
                let mut generic_sig: N = None;
                let mut types: Vec<Id> = Vec::new();
                let Some(node) = self.pop_node()? else {
                    return Ok(None);
                };
                match self.kind_of(node)? {
                    Kind::DependentGenericSignature => generic_sig = Some(node),
                    Kind::Type => types.push(node),
                    _ => return Ok(None),
                }
                while let Some(node) = self.pop_node()? {
                    if self.kind_of(node)? != Kind::Type {
                        return Ok(None);
                    }
                    types.push(node);
                }
                let result = self.create_node(node_kind)?;
                for &ty in types.iter().rev() {
                    self.node_add_child(result, ty)?;
                }
                if let Some(sig) = generic_sig {
                    self.node_add_child(result, sig)?;
                }
                if is_serialized {
                    let node = self.create_node(Kind::IsSerialized)?;
                    self.node_add_child(result, node)?;
                }
                Ok(Some(result))
            }
            b'v' => {
                let idx = self.demangle_index();
                if idx < 0 {
                    return Ok(None);
                }
                if self.next_char() == b'r' {
                    return Ok(Some(
                        self.create_node_index(Kind::OutlinedReadOnlyObject, idx as u64)?,
                    ));
                }
                Ok(Some(
                    self.create_node_index(Kind::OutlinedVariable, idx as u64)?,
                ))
            }
            b'e' => {
                let params = self.demangle_bridged_method_params()?;
                if params.is_empty() {
                    return Ok(None);
                }
                Ok(Some(
                    self.create_node_text(Kind::OutlinedBridgedMethod, &params)?,
                ))
            }
            b'u' => Ok(Some(self.create_node(Kind::AsyncFunctionPointer)?)),
            b'U' => {
                let Some(global_actor) = self.pop_node_kind(Kind::Type)? else {
                    return Ok(None);
                };
                let Some(reabstraction) = self.pop_node()? else {
                    return Ok(None);
                };
                let node = self.create_node(Kind::ReabstractionThunkHelperWithGlobalActor)?;
                self.node_add_child(node, reabstraction)?;
                self.node_add_child(node, global_actor)?;
                Ok(Some(node))
            }
            b'J' => match self.peek_char() {
                b'S' => {
                    self.next_char();
                    self.demangle_auto_diff_subset_parameters_thunk()
                }
                b'O' => {
                    self.next_char();
                    self.demangle_auto_diff_self_reordering_reabstraction_thunk()
                }
                b'V' => {
                    self.next_char();
                    self.demangle_auto_diff_function_or_simple_thunk(
                        Kind::AutoDiffDerivativeVTableThunk,
                    )
                }
                _ => self.demangle_auto_diff_function_or_simple_thunk(Kind::AutoDiffFunction),
            },
            b'w' => match self.next_char() {
                b'b' => Ok(Some(self.create_node(Kind::BackDeploymentThunk)?)),
                b'B' => Ok(Some(self.create_node(Kind::BackDeploymentFallback)?)),
                b'S' => Ok(Some(self.create_node(Kind::HasSymbolQuery)?)),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    fn demangle_auto_diff_function_or_simple_thunk(&mut self, node_kind: Kind) -> R {
        let mut result = Some(self.create_node(node_kind)?);
        while let Some(original) = self.pop_node()? {
            result = self.add_child(result, Some(original))?;
        }
        let first = result.ok_or(Stop::Malformed)?;
        self.tree.reverse_children(first, 0)?;
        let kind = self.demangle_auto_diff_function_kind()?;
        result = self.add_child(result, kind)?;
        let subset = self.demangle_index_subset()?;
        result = self.add_child(result, subset)?;
        if !self.next_if(b'p') {
            return Ok(None);
        }
        let subset = self.demangle_index_subset()?;
        result = self.add_child(result, subset)?;
        if !self.next_if(b'r') {
            return Ok(None);
        }
        Ok(result)
    }

    fn demangle_auto_diff_function_kind(&mut self) -> R {
        let kind = self.next_char();
        if !matches!(kind, b'f' | b'r' | b'd' | b'p') {
            return Ok(None);
        }
        Ok(Some(self.create_node_index(
            Kind::AutoDiffFunctionKind,
            u64::from(kind),
        )?))
    }

    fn demangle_auto_diff_subset_parameters_thunk(&mut self) -> R {
        let mut result = Some(self.create_node(Kind::AutoDiffSubsetParametersThunk)?);
        while let Some(node) = self.pop_node()? {
            result = self.add_child(result, Some(node))?;
        }
        let first = result.ok_or(Stop::Malformed)?;
        self.tree.reverse_children(first, 0)?;
        let kind = self.demangle_auto_diff_function_kind()?;
        result = self.add_child(result, kind)?;
        let subset = self.demangle_index_subset()?;
        result = self.add_child(result, subset)?;
        if !self.next_if(b'p') {
            return Ok(None);
        }
        let subset = self.demangle_index_subset()?;
        result = self.add_child(result, subset)?;
        if !self.next_if(b'r') {
            return Ok(None);
        }
        let subset = self.demangle_index_subset()?;
        result = self.add_child(result, subset)?;
        if !self.next_if(b'P') {
            return Ok(None);
        }
        Ok(result)
    }

    fn demangle_auto_diff_self_reordering_reabstraction_thunk(&mut self) -> R {
        let result = self.create_node(Kind::AutoDiffSelfReorderingReabstractionThunk)?;
        let sig = self.pop_node_kind(Kind::DependentGenericSignature)?;
        self.add_child(Some(result), sig)?;
        let ty = self.pop_node_kind(Kind::Type)?;
        let mut result = self.add_child(Some(result), ty)?;
        let ty = self.pop_node_kind(Kind::Type)?;
        result = self.add_child(result, ty)?;
        if let Some(node) = result {
            self.tree.reverse_children(node, 0)?;
        }
        let kind = self.demangle_auto_diff_function_kind()?;
        self.add_child(result, kind)
    }

    fn demangle_differentiability_witness(&mut self) -> R {
        let mut result = Some(self.create_node(Kind::DifferentiabilityWitness)?);
        let optional_gen_sig = self.pop_node_kind(Kind::DependentGenericSignature)?;
        while let Some(node) = self.pop_node()? {
            result = self.add_child(result, Some(node))?;
        }
        let first = result.ok_or(Stop::Malformed)?;
        self.tree.reverse_children(first, 0)?;
        let kind = match self.next_char() {
            c @ (b'f' | b'r' | b'd' | b'l') => c,
            _ => return Ok(None),
        };
        let kind_node = self.create_node_index(Kind::Index, u64::from(kind))?;
        result = self.add_child(result, Some(kind_node))?;
        let subset = self.demangle_index_subset()?;
        result = self.add_child(result, subset)?;
        if !self.next_if(b'p') {
            return Ok(None);
        }
        let subset = self.demangle_index_subset()?;
        result = self.add_child(result, subset)?;
        if !self.next_if(b'r') {
            return Ok(None);
        }
        self.add_child(result, optional_gen_sig)?;
        Ok(result)
    }

    fn demangle_index_subset(&mut self) -> R {
        let mut text = String::new();
        loop {
            let c = self.peek_char();
            if c != b'S' && c != b'U' {
                break;
            }
            self.meter.tick()?;
            text.push(char::from(c));
            self.next_char();
        }
        if text.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.create_node_text(Kind::IndexSubset, &text)?))
    }
}

// ---- specializations, witnesses, special types, entities ----------------------

/// `FunctionSigSpecializationParamKind` values.
pub(super) mod param_kind {
    pub(crate) const CONSTANT_PROP_FUNCTION: u64 = 0;
    pub(crate) const CONSTANT_PROP_GLOBAL: u64 = 1;
    pub(crate) const CONSTANT_PROP_INTEGER: u64 = 2;
    pub(crate) const CONSTANT_PROP_FLOAT: u64 = 3;
    pub(crate) const CONSTANT_PROP_STRING: u64 = 4;
    pub(crate) const CLOSURE_PROP: u64 = 5;
    pub(crate) const BOX_TO_VALUE: u64 = 6;
    pub(crate) const BOX_TO_STACK: u64 = 7;
    pub(crate) const IN_OUT_TO_OUT: u64 = 8;
    pub(crate) const CONSTANT_PROP_KEY_PATH: u64 = 9;
    pub(crate) const DEAD: u64 = 1 << 6;
    pub(crate) const OWNED_TO_GUARANTEED: u64 = 1 << 7;
    pub(crate) const SROA: u64 = 1 << 8;
    pub(crate) const GUARANTEED_TO_OWNED: u64 = 1 << 9;
    pub(crate) const EXISTENTIAL_TO_GENERIC: u64 = 1 << 10;
}

/// `decodeValueWitnessKind`: the position of the code in `ValueWitnessMangling.def`.
pub(super) fn decode_value_witness_kind(code: [u8; 2]) -> Option<u32> {
    const CODES: [&[u8; 2]; 24] = [
        b"al", b"ca", b"ta", b"de", b"xx", b"XX", b"Xx", b"CP", b"Cp", b"cp", b"Tk", b"tk", b"pr",
        b"TK", b"Cc", b"Tt", b"tT", b"xs", b"xg", b"ug", b"up", b"ui", b"et", b"st",
    ];
    CODES
        .iter()
        .position(|c| **c == code)
        .and_then(|p| u32::try_from(p).ok())
}

impl<'a> Demangler<'a> {
    fn demangle_differentiable_function_type(&mut self) -> R {
        let kind = match self.next_char() {
            c @ (b'f' | b'r' | b'd' | b'l') => c,
            _ => return Ok(None),
        };
        Ok(Some(self.create_node_index(
            Kind::DifferentiableFunctionType,
            u64::from(kind),
        )?))
    }

    fn demangle_lifetime_dependence_kind(&mut self, is_self_dependence: bool) -> R {
        let kind = match self.next_char() {
            b's' => b's',
            b'i' => b'i',
            _ => return Ok(None),
        };
        if is_self_dependence {
            return Ok(Some(self.create_node_index(
                Kind::SelfLifetimeDependence,
                u64::from(kind),
            )?));
        }
        let index = self.create_node_index(Kind::Index, u64::from(kind))?;
        let child = self.pop_type_and_get_child()?;
        let node =
            self.create_with_children(Kind::ParamLifetimeDependence, &[Some(index), child])?;
        self.create_type(node)
    }

    fn demangle_bridged_method_params(&mut self) -> Result<String, Stop> {
        if self.next_if(b'_') {
            return Ok(String::new());
        }
        let mut out = String::new();
        let kind = self.next_char();
        match kind {
            b'o' | b'p' | b'a' | b'm' => out.push(char::from(kind)),
            _ => return Ok(String::new()),
        }
        while !self.next_if(b'_') {
            self.meter.tick()?;
            let c = self.next_char();
            if c != b'n' && c != b'b' && c != b'g' {
                return Ok(String::new());
            }
            out.push(char::from(c));
        }
        Ok(out)
    }

    fn demangle_generic_specialization(&mut self, spec_kind: Kind) -> R {
        let Some(spec) = self.demangle_spec_attributes(spec_kind)? else {
            return Ok(None);
        };
        let Some(ty_list) = self.pop_type_list()? else {
            return Ok(None);
        };
        let count = self.tree.num_children(ty_list)?;
        for i in 0..count {
            let ty = self.tree.child(ty_list, i)?;
            let param = self.create_with_child(Kind::GenericSpecializationParam, ty)?;
            let param = param.ok_or(Stop::Malformed)?;
            self.node_add_child(spec, param)?;
        }
        Ok(Some(spec))
    }

    fn demangle_function_specialization(&mut self) -> R {
        let mut spec = self.demangle_spec_attributes(Kind::FunctionSignatureSpecialization)?;
        while spec.is_some() && !self.next_if(b'_') {
            self.meter.tick()?;
            let param =
                self.demangle_func_spec_param(Kind::FunctionSignatureSpecializationParam)?;
            spec = self.add_child(spec, param)?;
        }
        if !self.next_if(b'n') {
            let param =
                self.demangle_func_spec_param(Kind::FunctionSignatureSpecializationReturn)?;
            spec = self.add_child(spec, param)?;
        }
        let Some(spec) = spec else {
            return Ok(None);
        };
        let num = self.tree.num_children(spec)?;
        for idx in 0..num {
            self.meter.tick()?;
            let pos = num.saturating_sub(idx).saturating_sub(1);
            let param = self.tree.child_req(spec, pos)?;
            if self.kind_of(param)? != Kind::FunctionSignatureSpecializationParam {
                continue;
            }
            if self.tree.num_children(param)? == 0 {
                continue;
            }
            let kind_nd = self.tree.first_child_req(param)?;
            if self.kind_of(kind_nd)? != Kind::FunctionSignatureSpecializationParamKind {
                return Err(Stop::Malformed);
            }
            let param_kind = self.tree.index(kind_nd)? & 0xFFFF_FFFF;
            match param_kind {
                param_kind::CONSTANT_PROP_FUNCTION
                | param_kind::CONSTANT_PROP_GLOBAL
                | param_kind::CONSTANT_PROP_STRING
                | param_kind::CONSTANT_PROP_KEY_PATH
                | param_kind::CLOSURE_PROP => {
                    let fixed_children = self.tree.num_children(param)?;
                    while let Some(ty) = self.pop_node_kind(Kind::Type)? {
                        if param_kind != param_kind::CLOSURE_PROP
                            && param_kind != param_kind::CONSTANT_PROP_KEY_PATH
                        {
                            return Ok(None);
                        }
                        self.node_add_child(param, ty)?;
                    }
                    let Some(name) = self.pop_node_kind(Kind::Identifier)? else {
                        return Ok(None);
                    };
                    let mut text = self.tree.text(name)?;
                    if param_kind == param_kind::CONSTANT_PROP_STRING && text.starts_with('_') {
                        text = text.get(1..).unwrap_or("");
                    }
                    let text = text.to_owned();
                    let payload = self.create_node_text(
                        Kind::FunctionSignatureSpecializationParamPayload,
                        &text,
                    )?;
                    self.node_add_child(param, payload)?;
                    self.tree.reverse_children(param, fixed_children)?;
                }
                _ => {}
            }
        }
        Ok(Some(spec))
    }

    fn demangle_func_spec_param(&mut self, kind: Kind) -> R {
        let param = self.create_node(kind)?;
        let pk = Kind::FunctionSignatureSpecializationParamKind;
        match self.next_char() {
            b'n' => Ok(Some(param)),
            b'c' => {
                let node = self.create_node_index(pk, param_kind::CLOSURE_PROP)?;
                self.add_child(Some(param), Some(node))
            }
            b'p' => match self.next_char() {
                b'f' => {
                    let node = self.create_node_index(pk, param_kind::CONSTANT_PROP_FUNCTION)?;
                    self.add_child(Some(param), Some(node))
                }
                b'g' => {
                    let node = self.create_node_index(pk, param_kind::CONSTANT_PROP_GLOBAL)?;
                    self.add_child(Some(param), Some(node))
                }
                b'i' => self.add_func_spec_param_number(param, param_kind::CONSTANT_PROP_INTEGER),
                b'd' => self.add_func_spec_param_number(param, param_kind::CONSTANT_PROP_FLOAT),
                b's' => {
                    let encoding = match self.next_char() {
                        b'b' => "u8",
                        b'w' => "u16",
                        b'c' => "objc",
                        _ => return Ok(None),
                    };
                    let node = self.create_node_index(pk, param_kind::CONSTANT_PROP_STRING)?;
                    self.add_child(Some(param), Some(node))?;
                    let payload = self.create_node_text(
                        Kind::FunctionSignatureSpecializationParamPayload,
                        encoding,
                    )?;
                    self.add_child(Some(param), Some(payload))
                }
                b'k' => {
                    let node = self.create_node_index(pk, param_kind::CONSTANT_PROP_KEY_PATH)?;
                    self.add_child(Some(param), Some(node))
                }
                _ => Ok(None),
            },
            b'e' => {
                let mut value = param_kind::EXISTENTIAL_TO_GENERIC;
                if self.next_if(b'D') {
                    value |= param_kind::DEAD;
                }
                if self.next_if(b'G') {
                    value |= param_kind::OWNED_TO_GUARANTEED;
                }
                if self.next_if(b'O') {
                    value |= param_kind::GUARANTEED_TO_OWNED;
                }
                if self.next_if(b'X') {
                    value |= param_kind::SROA;
                }
                let node = self.create_node_index(pk, value)?;
                self.add_child(Some(param), Some(node))
            }
            b'd' => {
                let mut value = param_kind::DEAD;
                if self.next_if(b'G') {
                    value |= param_kind::OWNED_TO_GUARANTEED;
                }
                if self.next_if(b'O') {
                    value |= param_kind::GUARANTEED_TO_OWNED;
                }
                if self.next_if(b'X') {
                    value |= param_kind::SROA;
                }
                let node = self.create_node_index(pk, value)?;
                self.add_child(Some(param), Some(node))
            }
            b'g' => {
                let mut value = param_kind::OWNED_TO_GUARANTEED;
                if self.next_if(b'X') {
                    value |= param_kind::SROA;
                }
                let node = self.create_node_index(pk, value)?;
                self.add_child(Some(param), Some(node))
            }
            b'o' => {
                let mut value = param_kind::GUARANTEED_TO_OWNED;
                if self.next_if(b'X') {
                    value |= param_kind::SROA;
                }
                let node = self.create_node_index(pk, value)?;
                self.add_child(Some(param), Some(node))
            }
            b'x' => {
                let node = self.create_node_index(pk, param_kind::SROA)?;
                self.add_child(Some(param), Some(node))
            }
            b'i' => {
                let node = self.create_node_index(pk, param_kind::BOX_TO_VALUE)?;
                self.add_child(Some(param), Some(node))
            }
            b's' => {
                let node = self.create_node_index(pk, param_kind::BOX_TO_STACK)?;
                self.add_child(Some(param), Some(node))
            }
            b'r' => {
                let node = self.create_node_index(pk, param_kind::IN_OUT_TO_OUT)?;
                self.add_child(Some(param), Some(node))
            }
            _ => Ok(None),
        }
    }

    fn add_func_spec_param_number(&mut self, param: Id, kind: u64) -> R {
        let node = self.create_node_index(Kind::FunctionSignatureSpecializationParamKind, kind)?;
        self.node_add_child(param, node)?;
        let mut digits = String::new();
        while is_digit(self.peek_char()) {
            self.meter.tick()?;
            digits.push(char::from(self.next_char()));
        }
        if digits.is_empty() {
            return Ok(None);
        }
        let payload =
            self.create_node_text(Kind::FunctionSignatureSpecializationParamPayload, &digits)?;
        self.add_child(Some(param), Some(payload))
    }

    fn demangle_spec_attributes(&mut self, spec_kind: Kind) -> R {
        let metatype_params_removed = self.next_if(b'm');
        let is_serialized = self.next_if(b'q');
        let async_removed = self.next_if(b'a');
        let pass_id = i32::from(self.next_char()).saturating_sub(i32::from(b'0'));
        if !(0..10).contains(&pass_id) {
            return Ok(None);
        }
        let spec = self.create_node(spec_kind)?;
        if metatype_params_removed {
            let node = self.create_node(Kind::MetatypeParamsRemoved)?;
            self.node_add_child(spec, node)?;
        }
        if is_serialized {
            let node = self.create_node(Kind::IsSerialized)?;
            self.node_add_child(spec, node)?;
        }
        if async_removed {
            let node = self.create_node(Kind::AsyncRemoved)?;
            self.node_add_child(spec, node)?;
        }
        let node = self.create_node_index(Kind::SpecializationPassID, pass_id as u64)?;
        self.node_add_child(spec, node)?;
        Ok(Some(spec))
    }

    /// The `O` witnesses: a type, with an optional generic signature in front.
    fn outlined_witness(&mut self, kind: Kind, with_index: bool) -> R {
        let case_idx = if with_index {
            self.demangle_index_as_node()?
        } else {
            None
        };
        if let Some(sig) = self.pop_node_kind(Kind::DependentGenericSignature)? {
            let ty = self.pop_node_kind(Kind::Type)?;
            return if with_index {
                self.create_with_children(kind, &[ty, Some(sig), case_idx])
            } else {
                self.create_with_children(kind, &[ty, Some(sig)])
            };
        }
        let ty = self.pop_node_kind(Kind::Type)?;
        if with_index {
            self.create_with_children(kind, &[ty, case_idx])
        } else {
            self.create_with_child(kind, ty)
        }
    }

    fn demangle_witness(&mut self) -> R {
        let c = self.next_char();
        match c {
            b'C' => {
                let entity = self.pop_node_if(is_entity)?;
                self.create_with_child(Kind::EnumCase, entity)
            }
            b'V' => {
                let ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_child(Kind::ValueWitnessTable, ty)
            }
            b'v' => {
                let directness = match self.next_char() {
                    b'd' => 0,
                    b'i' => 1,
                    _ => return Ok(None),
                };
                let node = self.create_node_index(Kind::Directness, directness)?;
                let entity = self.pop_node_if(is_entity)?;
                self.create_with_children(Kind::FieldOffset, &[Some(node), entity])
            }
            b'S' => {
                let proto = self.pop_protocol()?;
                self.create_with_child(Kind::ProtocolSelfConformanceWitnessTable, proto)
            }
            b'P' => {
                let conf = self.pop_protocol_conformance()?;
                self.create_with_child(Kind::ProtocolWitnessTable, conf)
            }
            b'p' => {
                let conf = self.pop_protocol_conformance()?;
                self.create_with_child(Kind::ProtocolWitnessTablePattern, conf)
            }
            b'G' => {
                let conf = self.pop_protocol_conformance()?;
                self.create_with_child(Kind::GenericProtocolWitnessTable, conf)
            }
            b'I' => {
                let conf = self.pop_protocol_conformance()?;
                self.create_with_child(Kind::GenericProtocolWitnessTableInstantiationFunction, conf)
            }
            b'r' => {
                let conf = self.pop_protocol_conformance()?;
                self.create_with_child(Kind::ResilientProtocolWitnessTable, conf)
            }
            b'l' => {
                let conf = self.pop_protocol_conformance()?;
                let ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_children(Kind::LazyProtocolWitnessTableAccessor, &[ty, conf])
            }
            b'L' => {
                let conf = self.pop_protocol_conformance()?;
                let ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_children(Kind::LazyProtocolWitnessTableCacheVariable, &[ty, conf])
            }
            b'a' => {
                let conf = self.pop_protocol_conformance()?;
                self.create_with_child(Kind::ProtocolWitnessTableAccessor, conf)
            }
            b't' => {
                let name = self.pop_node_if(is_decl_name)?;
                let conf = self.pop_protocol_conformance()?;
                self.create_with_children(Kind::AssociatedTypeMetadataAccessor, &[conf, name])
            }
            b'T' => {
                let proto_ty = self.pop_node_kind(Kind::Type)?;
                let conforming_type = self.pop_assoc_type_path()?;
                let conf = self.pop_protocol_conformance()?;
                self.create_with_children(
                    Kind::AssociatedTypeWitnessTableAccessor,
                    &[conf, conforming_type, proto_ty],
                )
            }
            b'b' => {
                let proto_ty = self.pop_node_kind(Kind::Type)?;
                let conf = self.pop_protocol_conformance()?;
                self.create_with_children(Kind::BaseWitnessTableAccessor, &[conf, proto_ty])
            }
            b'O' => match self.next_char() {
                b'C' => {
                    self.outlined_witness(Kind::OutlinedInitializeWithCopyNoValueWitness, false)
                }
                b'D' => self.outlined_witness(Kind::OutlinedAssignWithTakeNoValueWitness, false),
                b'F' => self.outlined_witness(Kind::OutlinedAssignWithCopyNoValueWitness, false),
                b'H' => self.outlined_witness(Kind::OutlinedDestroyNoValueWitness, false),
                b'y' => self.outlined_witness(Kind::OutlinedCopy, false),
                b'e' => self.outlined_witness(Kind::OutlinedConsume, false),
                b'r' => self.outlined_witness(Kind::OutlinedRetain, false),
                b's' => self.outlined_witness(Kind::OutlinedRelease, false),
                b'b' => self.outlined_witness(Kind::OutlinedInitializeWithTake, false),
                b'c' => self.outlined_witness(Kind::OutlinedInitializeWithCopy, false),
                b'd' => self.outlined_witness(Kind::OutlinedAssignWithTake, false),
                b'f' => self.outlined_witness(Kind::OutlinedAssignWithCopy, false),
                b'h' => self.outlined_witness(Kind::OutlinedDestroy, false),
                b'g' => self.outlined_witness(Kind::OutlinedEnumGetTag, false),
                b'i' => self.outlined_witness(Kind::OutlinedEnumTagStore, true),
                b'j' => self.outlined_witness(Kind::OutlinedEnumProjectDataForLoad, true),
                _ => Ok(None),
            },
            b'Z' | b'z' => {
                let decl_list = self.create_node(Kind::GlobalVariableOnceDeclList)?;
                let mut vars: Vec<Id> = Vec::new();
                while self.pop_node_kind(Kind::FirstElementMarker)?.is_some() {
                    let Some(identifier) = self.pop_node_if(is_decl_name)? else {
                        return Ok(None);
                    };
                    vars.push(identifier);
                }
                for &var in vars.iter().rev() {
                    self.node_add_child(decl_list, var)?;
                }
                let Some(context) = self.pop_context()? else {
                    return Ok(None);
                };
                let kind = if c == b'Z' {
                    Kind::GlobalVariableOnceFunction
                } else {
                    Kind::GlobalVariableOnceToken
                };
                self.create_with_children(kind, &[Some(context), Some(decl_list)])
            }
            b'J' => self.demangle_differentiability_witness(),
            _ => Ok(None),
        }
    }

    fn demangle_special_type(&mut self) -> R {
        let special_char = self.next_char();
        match special_char {
            b'E' => self.pop_function_type(Kind::NoEscapeFunctionType, false),
            b'A' => self.pop_function_type(Kind::EscapingAutoClosureType, false),
            b'f' => self.pop_function_type(Kind::ThinFunctionType, false),
            b'K' => self.pop_function_type(Kind::AutoClosureType, false),
            b'U' => self.pop_function_type(Kind::UncurriedFunctionType, false),
            b'L' => self.pop_function_type(Kind::EscapingObjCBlock, false),
            b'B' => self.pop_function_type(Kind::ObjCBlock, false),
            b'C' => self.pop_function_type(Kind::CFunctionPointer, false),
            b'g' | b'G' => self.demangle_extended_existential_shape(special_char),
            // Needs a symbolic reference, which are never read here.
            b'j' => Ok(None),
            b'z' => match self.next_char() {
                b'B' => self.pop_function_type(Kind::ObjCBlock, true),
                b'C' => self.pop_function_type(Kind::CFunctionPointer, true),
                _ => Ok(None),
            },
            b'o' => self.wrap_popped_type(Kind::Unowned),
            b'u' => self.wrap_popped_type(Kind::Unmanaged),
            b'w' => self.wrap_popped_type(Kind::Weak),
            b'b' => self.wrap_popped_type(Kind::SILBoxType),
            b'D' => self.wrap_popped_type(Kind::DynamicSelf),
            b'M' => {
                let mtr = self.demangle_metatype_representation()?;
                let ty = self.pop_node_kind(Kind::Type)?;
                let node = self.create_with_children(Kind::Metatype, &[mtr, ty])?;
                self.create_type(node)
            }
            b'm' => {
                let mtr = self.demangle_metatype_representation()?;
                let ty = self.pop_node_kind(Kind::Type)?;
                let node = self.create_with_children(Kind::ExistentialMetatype, &[mtr, ty])?;
                self.create_type(node)
            }
            b'P' => {
                let reqs = self.demangle_constrained_existential_requirement_list()?;
                let base = self.pop_node_kind(Kind::Type)?;
                let node =
                    self.create_with_children(Kind::ConstrainedExistential, &[base, reqs])?;
                self.create_type(node)
            }
            b'p' => self.wrap_popped_type(Kind::ExistentialMetatype),
            b'c' => {
                let superclass = self.pop_node_kind(Kind::Type)?;
                let protocols = self.demangle_protocol_list()?;
                let node = self
                    .create_with_children(Kind::ProtocolListWithClass, &[protocols, superclass])?;
                self.create_type(node)
            }
            b'l' => {
                let protocols = self.demangle_protocol_list()?;
                let node = self.create_with_child(Kind::ProtocolListWithAnyObject, protocols)?;
                self.create_type(node)
            }
            b'X' | b'x' => {
                let mut signature: N = None;
                let mut generic_args: N = None;
                if special_char == b'X' {
                    signature = self.pop_node_kind(Kind::DependentGenericSignature)?;
                    if signature.is_none() {
                        return Ok(None);
                    }
                    generic_args = self.pop_type_list()?;
                    if generic_args.is_none() {
                        return Ok(None);
                    }
                }
                let Some(field_types) = self.pop_type_list()? else {
                    return Ok(None);
                };
                let layout = self.create_node(Kind::SILBoxLayout)?;
                let count = self.tree.num_children(field_types)?;
                for i in 0..count {
                    self.meter.tick()?;
                    let mut field_type = self.tree.child_req(field_types, i)?;
                    if self.kind_of(field_type)? != Kind::Type {
                        return Err(Stop::Malformed);
                    }
                    let mut is_mutable = false;
                    let first = self.tree.child_req(field_type, 0)?;
                    if self.kind_of(first)? == Kind::InOut {
                        is_mutable = true;
                        let inner = self.tree.first_child(first)?;
                        let Some(rebuilt) = self.create_type(inner)? else {
                            // `addChild` of a null child asserts.
                            return Err(Stop::Malformed);
                        };
                        field_type = rebuilt;
                    }
                    let field = self.create_node(if is_mutable {
                        Kind::SILBoxMutableField
                    } else {
                        Kind::SILBoxImmutableField
                    })?;
                    self.node_add_child(field, field_type)?;
                    self.node_add_child(layout, field)?;
                }
                let box_ty = self.create_node(Kind::SILBoxTypeWithLayout)?;
                self.node_add_child(box_ty, layout)?;
                if let Some(signature) = signature {
                    self.node_add_child(box_ty, signature)?;
                    let generic_args = generic_args.ok_or(Stop::Malformed)?;
                    self.node_add_child(box_ty, generic_args)?;
                }
                self.create_type(Some(box_ty))
            }
            b'Y' => self.demangle_any_generic_type(Kind::OtherNominalType),
            b'Z' => {
                let types = self.pop_type_list()?;
                let name = self.pop_node_kind(Kind::Identifier)?;
                let parent = self.pop_context()?;
                let anon = self.create_node(Kind::AnonymousContext)?;
                let anon = self.add_child(Some(anon), name)?;
                let anon = self.add_child(anon, parent)?;
                self.add_child(anon, types)
            }
            b'e' => {
                let node = self.create_node(Kind::ErrorType)?;
                self.create_type(Some(node))
            }
            b'S' => match self.next_char() {
                b'q' => self.wrap_popped_type(Kind::SugaredOptional),
                b'a' => self.wrap_popped_type(Kind::SugaredArray),
                b'D' => {
                    let value = self.pop_node_kind(Kind::Type)?;
                    let key = self.pop_node_kind(Kind::Type)?;
                    let node = self.create_with_children(Kind::SugaredDictionary, &[key, value])?;
                    self.create_type(node)
                }
                b'p' => self.wrap_popped_type(Kind::SugaredParen),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    /// `createType(createWithChild(kind, popNode(Type)))`.
    fn wrap_popped_type(&mut self, kind: Kind) -> R {
        let ty = self.pop_node_kind(Kind::Type)?;
        let node = self.create_with_child(kind, ty)?;
        self.create_type(node)
    }

    fn demangle_extended_existential_shape(&mut self, node_kind: u8) -> R {
        let ty = self.pop_node_kind(Kind::Type)?;
        let mut gen_sig: N = None;
        if node_kind == b'G' {
            gen_sig = self.pop_node_kind(Kind::DependentGenericSignature)?;
        }
        if gen_sig.is_some() {
            self.create_with_children(Kind::ExtendedExistentialTypeShape, &[gen_sig, ty])
        } else {
            self.create_with_child(Kind::ExtendedExistentialTypeShape, ty)
        }
    }

    fn demangle_metatype_representation(&mut self) -> R {
        match self.next_char() {
            b't' => Ok(Some(
                self.create_node_text(Kind::MetatypeRepresentation, "@thin")?,
            )),
            b'T' => Ok(Some(
                self.create_node_text(Kind::MetatypeRepresentation, "@thick")?,
            )),
            b'o' => Ok(Some(self.create_node_text(
                Kind::MetatypeRepresentation,
                "@objc_metatype",
            )?)),
            _ => Ok(None),
        }
    }

    fn demangle_accessor(&mut self, child_node: N) -> R {
        let kind = match self.next_char() {
            b'm' => Kind::MaterializeForSet,
            b's' => Kind::Setter,
            b'g' => Kind::Getter,
            b'G' => Kind::GlobalGetter,
            b'w' => Kind::WillSet,
            b'W' => Kind::DidSet,
            b'r' => Kind::ReadAccessor,
            b'M' => Kind::ModifyAccessor,
            b'i' => Kind::InitAccessor,
            b'a' => match self.next_char() {
                b'O' => Kind::OwningMutableAddressor,
                b'o' => Kind::NativeOwningMutableAddressor,
                b'P' => Kind::NativePinningMutableAddressor,
                b'u' => Kind::UnsafeMutableAddressor,
                _ => return Ok(None),
            },
            b'l' => match self.next_char() {
                b'O' => Kind::OwningAddressor,
                b'o' => Kind::NativeOwningAddressor,
                b'p' => Kind::NativePinningAddressor,
                b'u' => Kind::UnsafeAddressor,
                _ => return Ok(None),
            },
            b'p' => return Ok(child_node),
            _ => return Ok(None),
        };
        self.create_with_child(kind, child_node)
    }

    fn demangle_function_entity(&mut self) -> R {
        #[derive(PartialEq)]
        enum Args {
            None,
            TypeAndMaybePrivateName,
            TypeAndIndex,
            Index,
        }
        let (args, kind) = match self.next_char() {
            b'D' => (Args::None, Kind::Deallocator),
            b'd' => (Args::None, Kind::Destructor),
            b'E' => (Args::None, Kind::IVarDestroyer),
            b'e' => (Args::None, Kind::IVarInitializer),
            b'i' => (Args::None, Kind::Initializer),
            b'C' => (Args::TypeAndMaybePrivateName, Kind::Allocator),
            b'c' => (Args::TypeAndMaybePrivateName, Kind::Constructor),
            b'U' => (Args::TypeAndIndex, Kind::ExplicitClosure),
            b'u' => (Args::TypeAndIndex, Kind::ImplicitClosure),
            b'A' => (Args::Index, Kind::DefaultArgumentInitializer),
            b'm' => return self.demangle_entity(Kind::Macro),
            b'M' => return self.demangle_macro_expansion(),
            b'p' => return self.demangle_entity(Kind::GenericTypeParamDecl),
            b'P' => (Args::None, Kind::PropertyWrapperBackingInitializer),
            b'W' => (Args::None, Kind::PropertyWrapperInitFromProjectedValue),
            _ => return Ok(None),
        };
        let mut name_or_index: N = None;
        let mut param_type: N = None;
        let mut label_list: N = None;
        match args {
            Args::None => {}
            Args::TypeAndMaybePrivateName => {
                name_or_index = self.pop_node_kind(Kind::PrivateDeclName)?;
                param_type = self.pop_node_kind(Kind::Type)?;
                label_list = self.pop_function_param_labels(param_type)?;
            }
            Args::TypeAndIndex => {
                name_or_index = self.demangle_index_as_node()?;
                param_type = self.pop_node_kind(Kind::Type)?;
            }
            Args::Index => {
                name_or_index = self.demangle_index_as_node()?;
            }
        }
        let context = self.pop_context()?;
        let mut entity = self.create_with_child(kind, context)?;
        match args {
            Args::None => {}
            Args::Index => entity = self.add_child(entity, name_or_index)?,
            Args::TypeAndMaybePrivateName => {
                self.add_child(entity, label_list)?;
                entity = self.add_child(entity, param_type)?;
                self.add_child(entity, name_or_index)?;
            }
            Args::TypeAndIndex => {
                entity = self.add_child(entity, name_or_index)?;
                entity = self.add_child(entity, param_type)?;
            }
        }
        Ok(entity)
    }

    fn demangle_entity(&mut self, kind: Kind) -> R {
        let ty = self.pop_node_kind(Kind::Type)?;
        let label_list = self.pop_function_param_labels(ty)?;
        let name = self.pop_node_if(is_decl_name)?;
        let context = self.pop_context()?;
        let result = if label_list.is_some() {
            self.create_with_children(kind, &[context, name, label_list, ty])?
        } else {
            self.create_with_children(kind, &[context, name, ty])?
        };
        self.set_parent_for_opaque_return_type_nodes(result, ty)
    }

    fn demangle_variable(&mut self) -> R {
        let variable = self.demangle_entity(Kind::Variable)?;
        self.demangle_accessor(variable)
    }

    fn demangle_subscript(&mut self) -> R {
        let private_name = self.pop_node_kind(Kind::PrivateDeclName)?;
        let ty = self.pop_node_kind(Kind::Type)?;
        let label_list = self.pop_function_param_labels(ty)?;
        let context = self.pop_context()?;
        if ty.is_none() {
            return Ok(None);
        }
        let subscript = self.create_node(Kind::Subscript)?;
        let mut subscript = self.add_child(Some(subscript), context)?;
        self.add_child(subscript, label_list)?;
        subscript = self.add_child(subscript, ty)?;
        self.add_child(subscript, private_name)?;
        subscript = self.set_parent_for_opaque_return_type_nodes(subscript, ty)?;
        self.demangle_accessor(subscript)
    }

    fn demangle_protocol_list(&mut self) -> R {
        let type_list = self.create_node(Kind::TypeList)?;
        let proto_list = self.create_with_child(Kind::ProtocolList, Some(type_list))?;
        if self.pop_node_kind(Kind::EmptyList)?.is_none() {
            loop {
                let first_elem = self.pop_node_kind(Kind::FirstElementMarker)?.is_some();
                let Some(proto) = self.pop_protocol()? else {
                    return Ok(None);
                };
                self.node_add_child(type_list, proto)?;
                if first_elem {
                    break;
                }
            }
            self.tree.reverse_children(type_list, 0)?;
        }
        Ok(proto_list)
    }

    fn demangle_protocol_list_type(&mut self) -> R {
        let proto_list = self.demangle_protocol_list()?;
        self.create_type(proto_list)
    }

    fn demangle_constrained_existential_requirement_list(&mut self) -> R {
        let req_list = self.create_node(Kind::ConstrainedExistentialRequirementList)?;
        loop {
            let first_elem = self.pop_node_kind(Kind::FirstElementMarker)?.is_some();
            let Some(req) = self.pop_node_if(is_requirement)? else {
                return Ok(None);
            };
            self.node_add_child(req_list, req)?;
            if first_elem {
                break;
            }
        }
        self.tree.reverse_children(req_list, 0)?;
        Ok(Some(req_list))
    }

    fn demangle_generic_signature(&mut self, has_param_counts: bool) -> R {
        let sig = self.create_node(Kind::DependentGenericSignature)?;
        if has_param_counts {
            while !self.next_if(b'l') {
                self.meter.tick()?;
                let mut count = 0;
                if !self.next_if(b'z') {
                    count = self.demangle_index().wrapping_add(1);
                }
                if count < 0 {
                    return Ok(None);
                }
                let node =
                    self.create_node_index(Kind::DependentGenericParamCount, count as u64)?;
                self.node_add_child(sig, node)?;
            }
        } else {
            let node = self.create_node_index(Kind::DependentGenericParamCount, 1)?;
            self.node_add_child(sig, node)?;
        }
        let num_counts = self.tree.num_children(sig)?;
        while let Some(req) = self.pop_node_if(is_requirement)? {
            self.node_add_child(sig, req)?;
        }
        self.tree.reverse_children(sig, num_counts)?;
        Ok(Some(sig))
    }

    fn demangle_generic_requirement(&mut self) -> R {
        #[derive(Clone, Copy, PartialEq)]
        enum TypeKind {
            Generic,
            Assoc,
            CompoundAssoc,
            Substitution,
        }
        #[derive(Clone, Copy, PartialEq)]
        enum ConstraintKind {
            Protocol,
            BaseClass,
            SameType,
            SameShape,
            Layout,
            PackMarker,
            Inverse,
        }
        use ConstraintKind as C;
        use TypeKind as T;
        let mut inverse_kind: N = None;
        let (constraint_kind, type_kind) = match self.next_char() {
            b'v' => (C::PackMarker, T::Generic),
            b'c' => (C::BaseClass, T::Assoc),
            b'C' => (C::BaseClass, T::CompoundAssoc),
            b'b' => (C::BaseClass, T::Generic),
            b'B' => (C::BaseClass, T::Substitution),
            b't' => (C::SameType, T::Assoc),
            b'T' => (C::SameType, T::CompoundAssoc),
            b's' => (C::SameType, T::Generic),
            b'S' => (C::SameType, T::Substitution),
            b'm' => (C::Layout, T::Assoc),
            b'M' => (C::Layout, T::CompoundAssoc),
            b'l' => (C::Layout, T::Generic),
            b'L' => (C::Layout, T::Substitution),
            b'p' => (C::Protocol, T::Assoc),
            b'P' => (C::Protocol, T::CompoundAssoc),
            b'Q' => (C::Protocol, T::Substitution),
            b'h' => (C::SameShape, T::Generic),
            b'i' => {
                inverse_kind = self.demangle_index_as_node()?;
                if inverse_kind.is_none() {
                    return Ok(None);
                }
                (C::Inverse, T::Generic)
            }
            b'I' => {
                inverse_kind = self.demangle_index_as_node()?;
                if inverse_kind.is_none() {
                    return Ok(None);
                }
                (C::Inverse, T::Substitution)
            }
            _ => {
                self.push_back()?;
                (C::Protocol, T::Generic)
            }
        };
        let constr_ty = match type_kind {
            T::Generic => {
                let param = self.demangle_generic_param_index()?;
                self.create_type(param)?
            }
            T::Assoc => {
                let param = self.demangle_generic_param_index()?;
                let ty = self.demangle_associated_type_simple(param)?;
                self.add_substitution(ty)?;
                ty
            }
            T::CompoundAssoc => {
                let param = self.demangle_generic_param_index()?;
                let ty = self.demangle_associated_type_compound(param)?;
                self.add_substitution(ty)?;
                ty
            }
            T::Substitution => self.pop_node_kind(Kind::Type)?,
        };
        match constraint_kind {
            C::PackMarker => {
                self.create_with_child(Kind::DependentGenericParamPackMarker, constr_ty)
            }
            C::Protocol => {
                let proto = self.pop_protocol()?;
                self.create_with_children(
                    Kind::DependentGenericConformanceRequirement,
                    &[constr_ty, proto],
                )
            }
            C::Inverse => self.create_with_children(
                Kind::DependentGenericInverseConformanceRequirement,
                &[constr_ty, inverse_kind],
            ),
            C::BaseClass => {
                let ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_children(
                    Kind::DependentGenericConformanceRequirement,
                    &[constr_ty, ty],
                )
            }
            C::SameType => {
                let ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_children(
                    Kind::DependentGenericSameTypeRequirement,
                    &[constr_ty, ty],
                )
            }
            C::SameShape => {
                let ty = self.pop_node_kind(Kind::Type)?;
                self.create_with_children(
                    Kind::DependentGenericSameShapeRequirement,
                    &[constr_ty, ty],
                )
            }
            C::Layout => {
                let c = self.next_char();
                let mut size: N = None;
                let mut alignment: N = None;
                let name = match c {
                    b'U' => "U",
                    b'R' => "R",
                    b'N' => "N",
                    b'C' => "C",
                    b'D' => "D",
                    b'T' => "T",
                    b'B' => "B",
                    b'E' => {
                        size = self.demangle_index_as_node()?;
                        if size.is_none() {
                            return Ok(None);
                        }
                        alignment = self.demangle_index_as_node()?;
                        "E"
                    }
                    b'e' => {
                        size = self.demangle_index_as_node()?;
                        if size.is_none() {
                            return Ok(None);
                        }
                        "e"
                    }
                    b'M' => {
                        size = self.demangle_index_as_node()?;
                        if size.is_none() {
                            return Ok(None);
                        }
                        alignment = self.demangle_index_as_node()?;
                        "M"
                    }
                    b'm' => {
                        size = self.demangle_index_as_node()?;
                        if size.is_none() {
                            return Ok(None);
                        }
                        "m"
                    }
                    b'S' => {
                        size = self.demangle_index_as_node()?;
                        if size.is_none() {
                            return Ok(None);
                        }
                        "S"
                    }
                    _ => return Ok(None),
                };
                let name_node = self.create_node_text(Kind::Identifier, name)?;
                let layout = self.create_with_children(
                    Kind::DependentGenericLayoutRequirement,
                    &[constr_ty, Some(name_node)],
                )?;
                if size.is_some() {
                    self.add_child(layout, size)?;
                }
                if alignment.is_some() {
                    self.add_child(layout, alignment)?;
                }
                Ok(layout)
            }
        }
    }

    fn demangle_generic_type(&mut self) -> R {
        let gen_sig = self.pop_node_kind(Kind::DependentGenericSignature)?;
        let ty = self.pop_node_kind(Kind::Type)?;
        let node = self.create_with_children(Kind::DependentGenericType, &[gen_sig, ty])?;
        self.create_type(node)
    }

    fn demangle_value_witness(&mut self) -> R {
        let code = [self.next_char(), self.next_char()];
        let Some(kind) = decode_value_witness_kind(code) else {
            return Ok(None);
        };
        let vw = self.create_node(Kind::ValueWitness)?;
        let index = self.create_node_index(Kind::Index, u64::from(kind))?;
        self.add_child(Some(vw), Some(index))?;
        let ty = self.pop_node_kind(Kind::Type)?;
        self.add_child(Some(vw), ty)
    }

    fn demangle_macro_expansion(&mut self) -> R {
        let (kind, is_attached, is_freestanding) = match self.next_char() {
            b'a' => (Kind::AccessorAttachedMacroExpansion, true, false),
            b'r' => (Kind::MemberAttributeAttachedMacroExpansion, true, false),
            b'm' => (Kind::MemberAttachedMacroExpansion, true, false),
            b'p' => (Kind::PeerAttachedMacroExpansion, true, false),
            b'c' => (Kind::ConformanceAttachedMacroExpansion, true, false),
            b'e' => (Kind::ExtensionAttachedMacroExpansion, true, false),
            b'q' => (Kind::PreambleAttachedMacroExpansion, true, false),
            b'b' => (Kind::BodyAttachedMacroExpansion, true, false),
            b'f' => (Kind::FreestandingMacroExpansion, false, true),
            b'u' => (Kind::MacroExpansionUniqueName, false, false),
            b'X' => {
                let line = self.demangle_index();
                let col = self.demangle_index();
                let line_node = self.create_node_index(Kind::Index, i64::from(line) as u64)?;
                let col_node = self.create_node_index(Kind::Index, i64::from(col) as u64)?;
                let buffer = self.pop_node_kind(Kind::Identifier)?;
                let module = self.pop_node_kind(Kind::Identifier)?;
                return self.create_with_children(
                    Kind::MacroExpansionLoc,
                    &[module, buffer, Some(line_node), Some(col_node)],
                );
            }
            _ => return Ok(None),
        };
        let macro_name = self.pop_node_kind(Kind::Identifier)?;
        let mut private_discriminator: N = None;
        if is_freestanding {
            private_discriminator = self.pop_node_kind(Kind::PrivateDeclName)?;
        }
        let mut attached_name: N = None;
        if is_attached {
            attached_name = self.pop_node_if(is_decl_name)?;
        }
        let mut context = self.pop_node_if(is_macro_expansion_node_kind)?;
        if context.is_none() {
            context = self.pop_context()?;
        }
        let discriminator = self.demangle_index_as_node()?;
        let result = if is_attached {
            self.create_with_children(kind, &[context, attached_name, macro_name, discriminator])?
        } else {
            self.create_with_children(kind, &[context, macro_name, discriminator])?
        };
        if let Some(private_discriminator) = private_discriminator {
            let result = result.ok_or(Stop::Malformed)?;
            self.node_add_child(result, private_discriminator)?;
        }
        Ok(result)
    }
}

fn is_macro_expansion_node_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::AccessorAttachedMacroExpansion
            | Kind::MemberAttributeAttachedMacroExpansion
            | Kind::FreestandingMacroExpansion
            | Kind::MemberAttachedMacroExpansion
            | Kind::PeerAttachedMacroExpansion
            | Kind::ConformanceAttachedMacroExpansion
            | Kind::ExtensionAttachedMacroExpansion
            | Kind::MacroExpansionLoc
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::swift_reader::DEFAULT_LIMITS;

    fn demangler(limits: Limits) -> Demangler<'static> {
        Demangler {
            text: b"",
            pos: 0,
            tree: Tree::default(),
            node_stack: Vec::new(),
            substitutions: Vec::new(),
            words: Vec::new(),
            meter: Meter::new(limits),
        }
    }

    /// Word substitutions repeat a word: the identifier they build must stay
    /// under the text cap while it grows, not after.
    #[test]
    fn word_substitutions_cannot_grow_an_identifier_past_the_text_cap() {
        let word = format!("H{}", "a".repeat(1999));
        // The word, then an identifier of the word three times: 6,000 bytes.
        let name = format!("$s2000{word}0aaA0");
        assert_eq!(
            demangle_symbol(name.as_bytes(), DEFAULT_LIMITS).err(),
            Some(Stop::Output)
        );
    }

    /// RFC 3492 encoder with the digits of the Swift variant (`a`-`z`, `A`-`J`),
    /// for code points above 127 only. Test helper.
    #[allow(clippy::arithmetic_side_effects)]
    fn punycode_encode(code_points: &[u32]) -> String {
        fn digit(d: u32) -> char {
            let base = if d < 26 { b'a' } else { b'A' - 26 };
            char::from(base.wrapping_add(u8::try_from(d).unwrap_or(0)))
        }
        fn adapt(delta: u32, points: u32, first: bool) -> u32 {
            let mut delta = if first { delta / 700 } else { delta / 2 };
            delta += delta / points;
            let mut k = 0;
            while delta > 455 {
                delta /= 35;
                k += 36;
            }
            k + 36 * delta / (delta + 38)
        }
        let (mut n, mut delta, mut bias, mut done) = (128u32, 0u32, 72u32, 0u32);
        let mut out = String::new();
        while usize::try_from(done).unwrap_or(usize::MAX) < code_points.len() {
            let next = code_points
                .iter()
                .copied()
                .filter(|&c| c >= n)
                .min()
                .unwrap_or(n);
            delta += (next - n) * (done + 1);
            n = next;
            for &c in code_points {
                if c < n {
                    delta += 1;
                }
                if c == n {
                    let (mut q, mut k) = (delta, 36u32);
                    loop {
                        let t = if k <= bias { 1 } else { (k - bias).min(26) };
                        if q < t {
                            break;
                        }
                        out.push(digit(t + (q - t) % (36 - t)));
                        q = (q - t) / (36 - t);
                        k += 36;
                    }
                    out.push(digit(q));
                    bias = adapt(delta, done + 1, done == 0);
                    delta = 0;
                    done += 1;
                }
            }
            delta += 1;
            n += 1;
        }
        out
    }

    /// Punycode decoding inserts into the middle of a vector (the code points
    /// here come in descending order, so every insert is at the front): it pays
    /// for the elements it moves, so a small step limit ends it.
    #[test]
    fn punycode_decoding_is_charged_for_the_work_it_does() {
        let code_points: Vec<u32> = (0..1500u32).map(|k| 0x80 + 1499 - k).collect();
        let digits = punycode_encode(&code_points);
        let name = format!("$s00{}{digits}", digits.len());
        assert!(name.len() < 4096);
        assert!(demangle_symbol(name.as_bytes(), DEFAULT_LIMITS).is_ok());
        let small = Limits {
            steps: 30_000,
            ..DEFAULT_LIMITS
        };
        assert_eq!(
            demangle_symbol(name.as_bytes(), small).err(),
            Some(Stop::Steps)
        );
    }

    /// `change_kind` copies the text of the node: it pays for it.
    #[test]
    fn change_kind_is_charged_for_the_text_it_copies() {
        let limits = Limits {
            steps: 300,
            ..DEFAULT_LIMITS
        };
        let mut d = demangler(limits);
        let text = "a".repeat(4096);
        let made = d.create_node_text(Kind::Identifier, &text);
        assert!(made.is_ok());
        let node = made.ok();
        assert_eq!(d.change_kind(node, Kind::Module), Err(Stop::Steps));
    }

    /// A count that does not fit in an `int` is no number. The C++ wraps, and
    /// reads the eleven digits below as 1,410,065,408.
    #[test]
    fn a_count_that_overflows_an_int_is_no_number() {
        let mut d = demangler(DEFAULT_LIMITS);
        d.text = b"10000000000";
        assert_eq!(d.demangle_natural(), -1000);
        let mut d = demangler(DEFAULT_LIMITS);
        d.text = b"2147483647x";
        assert_eq!(d.demangle_natural(), 2_147_483_647);
    }

    /// Byte 0xFF cannot occur in a `&str`; a raw byte reader refuses it
    /// without recursing.
    #[test]
    fn the_skipped_byte_is_refused() {
        let mut d = demangler(DEFAULT_LIMITS);
        d.text = &[0xFF; 3];
        assert_eq!(d.demangle_operator(), Err(Stop::Unsupported));
    }
}
