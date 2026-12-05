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

//! Port of the Swift demangler's `NodePrinter.cpp`.
//!
//! Derived from the Swift project's demangler (lib/Demangling), Apache License 2.0 with
//! Runtime Library Exception; see LICENSE-SWIFT.txt.
//! Copyright (c) 2014 - 2017 Apple Inc. and the Swift project authors
//!
//! Function names follow the C++ ones (in snake case). A C++ `NodePointer` that may be
//! null is an `Option<Id>`. Every C++ assertion, `printer_unreachable` and
//! dereference of a null node is an `Err`. A node kind or branch that is not ported
//! is `Err(Stop::Unsupported)`.

use super::node::{Id, Kind, Tree};
use super::{Meter, Stop, Style};

pub(super) type N = Option<Id>;
type R = Result<N, Stop>;
type P = Result<(), Stop>;

/// The C++ `MaxDepth`: deeper nesting prints `<<too complex>>`.
const MAX_DEPTH: u32 = 768;

fn inc(depth: u32) -> u32 {
    depth.saturating_add(1)
}

/// The members of `swift::Demangle::DemangleOptions` that the two styles use.
#[derive(Clone)]
pub(super) struct Options {
    pub(super) synthesize_sugar_on_types: bool,
    pub(super) qualify_entities: bool,
    pub(super) display_extension_contexts: bool,
    pub(super) display_unmangled_suffix: bool,
    pub(super) display_module_names: bool,
    pub(super) display_generic_specializations: bool,
    pub(super) display_protocol_conformances: bool,
    pub(super) display_where_clauses: bool,
    pub(super) display_entity_types: bool,
    pub(super) display_local_name_contexts: bool,
    pub(super) shorten_partial_apply: bool,
    pub(super) shorten_thunk: bool,
    pub(super) shorten_value_witness: bool,
    pub(super) show_private_discriminators: bool,
    pub(super) show_function_argument_types: bool,
    pub(super) show_function_return_type: bool,
    pub(super) display_debugger_generated_module: bool,
    pub(super) display_stdlib_module: bool,
    pub(super) display_objc_module: bool,
    pub(super) print_for_type_name: bool,
    pub(super) show_async_resume_partial: bool,
    pub(super) show_closure_signature: bool,
}

impl Options {
    /// `DemangleOptions()`: what symbolic's `complete()` uses.
    pub(super) fn complete() -> Options {
        Options {
            synthesize_sugar_on_types: false,
            qualify_entities: true,
            display_extension_contexts: true,
            display_unmangled_suffix: true,
            display_module_names: true,
            display_generic_specializations: true,
            display_protocol_conformances: true,
            display_where_clauses: true,
            display_entity_types: true,
            display_local_name_contexts: true,
            shorten_partial_apply: false,
            shorten_thunk: false,
            shorten_value_witness: false,
            show_private_discriminators: true,
            show_function_argument_types: true,
            show_function_return_type: true,
            display_debugger_generated_module: true,
            display_stdlib_module: true,
            display_objc_module: true,
            print_for_type_name: false,
            show_async_resume_partial: true,
            show_closure_signature: true,
        }
    }

    /// `SimplifiedUIDemangleOptions()` with no return type and no argument types:
    /// what symbolic's `name_only()` uses.
    pub(super) fn name_only() -> Options {
        Options {
            synthesize_sugar_on_types: true,
            qualify_entities: true,
            display_extension_contexts: false,
            display_unmangled_suffix: false,
            display_module_names: false,
            display_generic_specializations: false,
            display_protocol_conformances: false,
            display_where_clauses: false,
            display_entity_types: false,
            shorten_partial_apply: true,
            shorten_thunk: true,
            shorten_value_witness: true,
            show_private_discriminators: false,
            show_function_argument_types: false,
            show_function_return_type: false,
            show_async_resume_partial: false,
            ..Options::complete()
        }
    }
}

/// Prints the tree rooted at `root` in `style` (`nodeToString`) on the caller's
/// meter, which comes back with the steps spent. An empty string from the Swift
/// printer (an invalid tree) is `Malformed`. The last value is the number of
/// bytes written, also when the print stopped.
pub(super) fn print(
    tree: &Tree,
    root: Id,
    style: Style,
    meter: Meter,
    cap: usize,
) -> (Result<String, Stop>, Meter, usize) {
    let options = match style {
        Style::NameOnly => Options::name_only(),
        Style::Complete => Options::complete(),
    };
    let mut printer = Printer::new(tree, options, meter, cap);
    let result = match printer.print_root(Some(root)) {
        Ok(text) if text.is_empty() => Err(Stop::Malformed),
        other => other,
    };
    let bytes = match &result {
        Ok(text) => text.len(),
        Err(_) => printer.out.len(),
    };
    (result, printer.meter, bytes)
}

/// `DemanglerPrinter << QuotedString`.
///
/// The loop is not charged to the step counter: `value` is the text of a node,
/// which is at most `MAX_TEXT_BYTES` (4,096) bytes (`Tree::push`), and each
/// byte adds at most four bytes (`\xNN`) to a string that the caller writes
/// with `w`, which stops at the output cap.
fn quoted_string(value: &str) -> String {
    let mut out = String::from("\"");
    for &c in value.as_bytes() {
        match c {
            b'\\' => out.push_str("\\\\"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'"' => out.push_str("\\\""),
            0 => out.push_str("\\0"),
            c if !(0x20..0x7F).contains(&c) => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push_str("\\x");
                out.push(char::from(
                    HEX.get(usize::from(c >> 4)).copied().unwrap_or(b'0'),
                ));
                out.push(char::from(
                    HEX.get(usize::from(c & 0xF)).copied().unwrap_or(b'0'),
                ));
            }
            c => out.push(char::from(c)),
        }
    }
    out.push('"');
    out
}

/// `genericParameterName`.
fn generic_parameter_name(depth: u64, index: u64) -> String {
    let mut name = String::new();
    let mut index = index;
    loop {
        let letter = u8::try_from(index % 26).unwrap_or(0);
        name.push(char::from(b'A'.wrapping_add(letter)));
        index /= 26;
        if index == 0 {
            break;
        }
    }
    if depth != 0 {
        name.push_str(&depth.to_string());
    }
    name
}

/// `toString(ValueWitnessKind)` by the kind's position in `ValueWitnessMangling.def`.
fn value_witness_name(index: u64) -> Result<&'static str, Stop> {
    const NAMES: [&str; 24] = [
        "allocateBuffer",
        "assignWithCopy",
        "assignWithTake",
        "deallocateBuffer",
        "destroy",
        "destroyBuffer",
        "destroyArray",
        "initializeBufferWithCopyOfBuffer",
        "initializeBufferWithCopy",
        "initializeWithCopy",
        "initializeBufferWithTake",
        "initializeWithTake",
        "projectBuffer",
        "initializeBufferWithTakeOfBuffer",
        "initializeArrayWithCopy",
        "initializeArrayWithTakeFrontToBack",
        "initializeArrayWithTakeBackToFront",
        "storeExtraInhabitant",
        "getExtraInhabitantIndex",
        "getEnumTag",
        "destructiveProjectEnumData",
        "destructiveInjectEnumTag",
        "getEnumTagSinglePayload",
        "storeEnumTagSinglePayload",
    ];
    usize::try_from(index)
        .ok()
        .and_then(|i| NAMES.get(i))
        .copied()
        .ok_or(Stop::Malformed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SugarType {
    None,
    Optional,
    ImplicitlyUnwrappedOptional,
    Array,
    Dictionary,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TypePrinting {
    NoType,
    WithColon,
    FunctionStyle,
}

/// `isSimpleType`.
fn is_simple_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::AssociatedType
            | Kind::AssociatedTypeRef
            | Kind::BoundGenericClass
            | Kind::BoundGenericEnum
            | Kind::BoundGenericStructure
            | Kind::BoundGenericProtocol
            | Kind::BoundGenericOtherNominalType
            | Kind::BoundGenericTypeAlias
            | Kind::BoundGenericFunction
            | Kind::BuiltinTypeName
            | Kind::BuiltinTupleType
            | Kind::Class
            | Kind::DependentGenericType
            | Kind::DependentMemberType
            | Kind::DependentGenericParamType
            | Kind::DynamicSelf
            | Kind::Enum
            | Kind::ErrorType
            | Kind::ExistentialMetatype
            | Kind::Metatype
            | Kind::MetatypeRepresentation
            | Kind::Module
            | Kind::Tuple
            | Kind::Pack
            | Kind::SILPackDirect
            | Kind::SILPackIndirect
            | Kind::ConstrainedExistentialRequirementList
            | Kind::ConstrainedExistentialSelf
            | Kind::Protocol
            | Kind::ProtocolSymbolicReference
            | Kind::ReturnType
            | Kind::SILBoxType
            | Kind::SILBoxTypeWithLayout
            | Kind::Structure
            | Kind::OtherNominalType
            | Kind::TupleElementName
            | Kind::TypeAlias
            | Kind::TypeList
            | Kind::LabelList
            | Kind::TypeSymbolicReference
            | Kind::SugaredOptional
            | Kind::SugaredArray
            | Kind::SugaredDictionary
            | Kind::SugaredParen
    )
}

pub(super) struct Printer<'t> {
    pub(super) tree: &'t Tree,
    pub(super) opts: Options,
    pub(super) out: String,
    pub(super) meter: Meter,
    cap: usize,
    pub(super) specialization_prefix_printed: bool,
    pub(super) is_valid: bool,
}

impl<'t> Printer<'t> {
    fn new(tree: &'t Tree, opts: Options, meter: Meter, cap: usize) -> Self {
        Printer {
            tree,
            opts,
            out: String::new(),
            meter,
            cap,
            specialization_prefix_printed: false,
            is_valid: true,
        }
    }

    /// `printRoot`: the text, or an empty string for an invalid tree.
    fn print_root(&mut self, root: N) -> Result<String, Stop> {
        self.is_valid = true;
        self.print(root, 0, false)?;
        if self.is_valid {
            return Ok(std::mem::take(&mut self.out));
        }
        Ok(String::new())
    }

    // ---- output ------------------------------------------------------

    /// Appends text. The reading must stay shorter than the cap.
    /// The check comes first: text that would reach the cap is not appended.
    pub(super) fn w(&mut self, s: &str) -> P {
        if self.out.len().saturating_add(s.len()) >= self.cap {
            return Err(Stop::Output);
        }
        self.out.push_str(s);
        Ok(())
    }

    pub(super) fn wnum(&mut self, n: u64) -> P {
        self.w(&n.to_string())
    }

    // ---- tree access -------------------------------------------------

    pub(super) fn kind(&self, id: Id) -> Result<Kind, Stop> {
        self.tree.kind(id)
    }

    pub(super) fn num_children(&self, id: Id) -> Result<usize, Stop> {
        self.tree.num_children(id)
    }

    /// `getChild`: null when out of range.
    pub(super) fn child(&self, id: Id, index: usize) -> R {
        self.tree.child(id, index)
    }

    /// `getChild(i)->…`: a missing child is a null dereference.
    pub(super) fn child_req(&self, id: Id, index: usize) -> Result<Id, Stop> {
        self.tree.child_req(id, index)
    }

    pub(super) fn text(&self, id: Id) -> Result<&'t str, Stop> {
        let tree: &'t Tree = self.tree;
        tree.text(id)
    }

    pub(super) fn index(&self, id: Id) -> Result<u64, Stop> {
        self.tree.index(id)
    }

    pub(super) fn children(&self, id: Id) -> Result<&'t [Id], Stop> {
        let tree: &'t Tree = self.tree;
        Ok(&tree.node(id)?.children)
    }

    pub(super) fn set_invalid(&mut self) {
        self.is_valid = false;
    }

    /// `print(Node->getChild(index), depth + 1)`.
    pub(super) fn pc(&mut self, node: Id, index: usize, depth: u32) -> P {
        let child = self.child(node, index)?;
        self.print(child, inc(depth), false)?;
        Ok(())
    }

    /// `print(node, depth + 1)`.
    pub(super) fn p(&mut self, node: N, depth: u32) -> P {
        self.print(node, inc(depth), false)?;
        Ok(())
    }

    /// `Printer << text; print(Node->getChild(0), depth + 1); return nullptr;`
    fn text_child0(&mut self, text: &str, node: Id, depth: u32) -> R {
        self.w(text)?;
        self.pc(node, 0, depth)?;
        Ok(None)
    }

    /// `printChildren(Node, depth, sep)`.
    pub(super) fn print_children(&mut self, node: N, depth: u32, sep: Option<&str>) -> P {
        let Some(node) = node else {
            return Ok(());
        };
        let children = self.children(node)?;
        let count = children.len();
        for (i, &child) in children.iter().enumerate() {
            self.print(Some(child), inc(depth), false)?;
            if let Some(sep) = sep
                && inc_usize(i) < count
            {
                self.w(sep)?;
            }
        }
        Ok(())
    }

    pub(super) fn get_first_child_of_kind(&mut self, node: N, kind: Kind) -> R {
        let Some(node) = node else {
            return Ok(None);
        };
        for &child in self.children(node)? {
            self.meter.tick()?;
            if self.kind(child)? == kind {
                return Ok(Some(child));
            }
        }
        Ok(None)
    }

    /// `getChildIf` (the node is dereferenced).
    pub(super) fn get_child_if(&mut self, node: Id, kind: Kind) -> R {
        self.get_first_child_of_kind(Some(node), kind)
    }

    fn print_bound_generic_no_sugar(&mut self, node: Id, depth: u32) -> P {
        if self.num_children(node)? < 2 {
            return Ok(());
        }
        let typelist = self.child(node, 1)?;
        self.pc(node, 0, depth)?;
        self.w("<")?;
        self.print_children(typelist, depth, Some(", "))?;
        self.w(">")
    }

    pub(super) fn print_optional_index(&mut self, node: Id) -> P {
        let kind = self.kind(node)?;
        if kind != Kind::Index && kind != Kind::UnknownIndex {
            return Err(Stop::Malformed);
        }
        if self.tree.has_index(node)? {
            self.w("#")?;
            let index = self.index(node)?;
            self.wnum(index)?;
            self.w(" ")?;
        }
        Ok(())
    }

    fn is_swift_module(&self, node: Id) -> Result<bool, Stop> {
        Ok(self.kind(node)? == Kind::Module && self.text(node)? == "Swift")
    }

    pub(super) fn print_context(&self, context: Id) -> Result<bool, Stop> {
        if !self.opts.qualify_entities {
            return Ok(false);
        }
        if self.kind(context)? == Kind::Module {
            let text = self.text(context)?;
            if text == "Swift" {
                return Ok(self.opts.display_stdlib_module);
            }
            if text == "__C" {
                return Ok(self.opts.display_objc_module);
            }
            if text.is_empty() {
                // `Options.HidingCurrentModule` is empty.
                return Ok(false);
            }
            if text.starts_with("__lldb_expr_") {
                return Ok(self.opts.display_debugger_generated_module);
            }
        }
        Ok(true)
    }

    pub(super) fn is_identifier(&self, node: Id, desired: &str) -> Result<bool, Stop> {
        Ok(self.kind(node)? == Kind::Identifier && self.text(node)? == desired)
    }

    fn is_simple_type(&mut self, node: Id) -> Result<bool, Stop> {
        let mut node = node;
        loop {
            // One step for each `Type` wrapper it looks through.
            self.meter.tick()?;
            let kind = self.kind(node)?;
            if kind == Kind::Type {
                node = self.child_req(node, 0)?;
                continue;
            }
            return match kind {
                Kind::ProtocolList => {
                    let first = self.child_req(node, 0)?;
                    Ok(self.num_children(first)? <= 1)
                }
                Kind::ProtocolListWithAnyObject => {
                    let first = self.child_req(node, 0)?;
                    let inner = self.child_req(first, 0)?;
                    Ok(self.num_children(inner)? == 0)
                }
                k => Ok(is_simple_kind(k)),
            };
        }
    }

    fn print_with_parens(&mut self, ty: Id, depth: u32) -> P {
        let needs_parens = !self.is_simple_type(ty)?;
        if needs_parens {
            self.w("(")?;
        }
        self.p(Some(ty), depth)?;
        if needs_parens {
            self.w(")")?;
        }
        Ok(())
    }

    fn find_sugar(&mut self, node: Id) -> Result<SugarType, Stop> {
        let mut node = node;
        loop {
            self.meter.tick()?;
            if self.num_children(node)? == 1 && self.kind(node)? == Kind::Type {
                node = self.child_req(node, 0)?;
                continue;
            }
            break;
        }
        if self.num_children(node)? != 2 {
            return Ok(SugarType::None);
        }
        let kind = self.kind(node)?;
        if kind != Kind::BoundGenericEnum && kind != Kind::BoundGenericStructure {
            return Ok(SugarType::None);
        }
        let first = self.child_req(node, 0)?;
        let unbound_type = self.child_req(first, 0)?;
        let type_args = self.child_req(node, 1)?;
        let name = self.child_req(unbound_type, 1)?;
        let module = self.child_req(unbound_type, 0)?;
        if kind == Kind::BoundGenericEnum {
            if self.is_identifier(name, "Optional")?
                && self.num_children(type_args)? == 1
                && self.is_swift_module(module)?
            {
                return Ok(SugarType::Optional);
            }
            if self.is_identifier(name, "ImplicitlyUnwrappedOptional")?
                && self.num_children(type_args)? == 1
                && self.is_swift_module(module)?
            {
                return Ok(SugarType::ImplicitlyUnwrappedOptional);
            }
            return Ok(SugarType::None);
        }
        if self.is_identifier(name, "Array")?
            && self.num_children(type_args)? == 1
            && self.is_swift_module(module)?
        {
            return Ok(SugarType::Array);
        }
        if self.is_identifier(name, "Dictionary")?
            && self.num_children(type_args)? == 2
            && self.is_swift_module(module)?
        {
            return Ok(SugarType::Dictionary);
        }
        Ok(SugarType::None)
    }

    pub(super) fn print_bound_generic(&mut self, node: Id, depth: u32) -> P {
        if self.num_children(node)? < 2 {
            return Ok(());
        }
        if self.num_children(node)? != 2 {
            return self.print_bound_generic_no_sugar(node, depth);
        }
        let kind = self.kind(node)?;
        if !self.opts.synthesize_sugar_on_types || kind == Kind::BoundGenericClass {
            return self.print_bound_generic_no_sugar(node, depth);
        }
        if kind == Kind::BoundGenericProtocol {
            let args = self.child(node, 1)?;
            self.print_children(args, depth, None)?;
            self.w(" as ")?;
            return self.pc(node, 0, depth);
        }
        let sugar = self.find_sugar(node)?;
        match sugar {
            SugarType::None => self.print_bound_generic_no_sugar(node, depth),
            SugarType::Optional | SugarType::ImplicitlyUnwrappedOptional => {
                let args = self.child_req(node, 1)?;
                let ty = self.child_req(args, 0)?;
                self.print_with_parens(ty, depth)?;
                self.w(if sugar == SugarType::Optional {
                    "?"
                } else {
                    "!"
                })
            }
            SugarType::Array => {
                let args = self.child_req(node, 1)?;
                let ty = self.child(args, 0)?;
                self.w("[")?;
                self.p(ty, depth)?;
                self.w("]")
            }
            SugarType::Dictionary => {
                let args = self.child_req(node, 1)?;
                let key_type = self.child(args, 0)?;
                let value_type = self.child(args, 1)?;
                self.w("[")?;
                self.p(key_type, depth)?;
                self.w(" : ")?;
                self.p(value_type, depth)?;
                self.w("]")
            }
        }
    }

    pub(super) fn print_function_parameters(
        &mut self,
        label_list: N,
        parameter_type: Id,
        depth: u32,
        show_types: bool,
    ) -> P {
        if self.kind(parameter_type)? != Kind::ArgumentTuple {
            self.set_invalid();
            return Ok(());
        }
        let parameters = self.child_req(parameter_type, 0)?;
        if self.kind(parameters)? != Kind::Type {
            return Err(Stop::Malformed);
        }
        let parameters = self.child_req(parameters, 0)?;
        if self.kind(parameters)? != Kind::Tuple {
            if show_types {
                self.w("(")?;
                self.p(Some(parameters), depth)?;
                self.w(")")?;
            } else {
                self.w("(_:)")?;
            }
            return Ok(());
        }
        let has_labels = match label_list {
            Some(list) => self.num_children(list)? > 0,
            None => false,
        };
        self.w("(")?;
        let params = self.children(parameters)?;
        for (param_index, &param) in params.iter().enumerate() {
            self.meter.tick()?;
            if param_index != 0 {
                self.w(if show_types { ", " } else { "" })?;
            }
            if self.kind(param)? != Kind::TupleElement {
                return Err(Stop::Malformed);
            }
            if has_labels {
                let list = label_list.ok_or(Stop::Malformed)?;
                let label = self.child_req(list, param_index)?;
                match self.kind(label)? {
                    Kind::Identifier => {
                        let text = self.text(label)?;
                        self.w(text)?;
                    }
                    Kind::FirstElementMarker => self.w("_")?,
                    _ => return Err(Stop::Malformed),
                }
                self.w(":")?;
            } else if !show_types {
                if let Some(label) = self.get_child_if(param, Kind::TupleElementName)? {
                    let text = self.text(label)?;
                    self.w(text)?;
                    self.w(":")?;
                } else {
                    self.w("_:")?;
                }
            }
            if has_labels && show_types {
                self.w(" ")?;
            }
            if show_types {
                self.p(Some(param), depth)?;
            }
        }
        self.w(")")
    }

    pub(super) fn print_function_type(&mut self, label_list: N, node: Id, depth: u32) -> P {
        if self.num_children(node)? < 2 {
            self.set_invalid();
            return Ok(());
        }
        let kind = self.kind(node)?;
        match kind {
            Kind::FunctionType | Kind::UncurriedFunctionType | Kind::NoEscapeFunctionType => {}
            Kind::AutoClosureType | Kind::EscapingAutoClosureType => self.w("@autoclosure ")?,
            Kind::ThinFunctionType => self.w("@convention(thin) ")?,
            Kind::CFunctionPointer => {
                self.print_convention_with_mangled_c_type(node, "c", depth)?
            }
            Kind::EscapingObjCBlock => {
                self.w("@escaping ")?;
                self.print_convention_with_mangled_c_type(node, "block", depth)?;
            }
            Kind::ObjCBlock => self.print_convention_with_mangled_c_type(node, "block", depth)?,
            _ => return Err(Stop::Malformed),
        }
        let arg_index = self
            .num_children(node)?
            .checked_sub(2)
            .ok_or(Stop::Malformed)?;
        let mut start_index = 0usize;
        let mut is_sendable = false;
        let mut is_async = false;
        let mut has_sending_result = false;
        let mut diff_kind: u8 = 0;
        let kind_at = |this: &Self, i: usize| -> Result<Kind, Stop> {
            let child = this.child_req(node, i)?;
            this.kind(child)
        };
        if kind_at(self, start_index)? == Kind::ClangType {
            start_index = inc_usize(start_index);
        }
        // The parser adds the annotations in one fixed order (lifetime
        // dependence, global actor, isolated(any), sending result,
        // differentiability, throws, concurrent, async) and the printer takes
        // them in that order, each at most once. Isolation and lifetime
        // attributes are printed as they are met; at most one of the three is
        // printed, since the order of two is not known. Any other layout
        // stops the walk short of the argument list and has no reading.
        let mut rank = 0u8;
        let mut attributes = 0u8;
        let mut thrown_error_node: N = None;
        while start_index < arg_index {
            self.meter.tick()?;
            let this_kind = kind_at(self, start_index)?;
            let this_rank = match this_kind {
                Kind::SelfLifetimeDependence => 1,
                Kind::GlobalActorFunctionType => 2,
                Kind::IsolatedAnyFunctionType => 3,
                Kind::SendingResultFunctionType => 4,
                Kind::DifferentiableFunctionType => 5,
                Kind::ThrowsAnnotation | Kind::TypedThrowsAnnotation => 6,
                Kind::ConcurrentFunctionType => 7,
                Kind::AsyncAnnotation => 8,
                _ => break,
            };
            if this_rank <= rank {
                break;
            }
            rank = this_rank;
            match this_kind {
                Kind::SelfLifetimeDependence
                | Kind::GlobalActorFunctionType
                | Kind::IsolatedAnyFunctionType => {
                    attributes = attributes.saturating_add(1);
                    if attributes > 1 {
                        break;
                    }
                    self.pc(node, start_index, depth)?;
                }
                Kind::SendingResultFunctionType => has_sending_result = true,
                Kind::DifferentiableFunctionType => {
                    let child = self.child_req(node, start_index)?;
                    diff_kind = u8::try_from(self.index(child)? & 0xFF).unwrap_or(0);
                }
                Kind::ThrowsAnnotation | Kind::TypedThrowsAnnotation => {
                    thrown_error_node = self.child(node, start_index)?;
                }
                Kind::ConcurrentFunctionType => is_sendable = true,
                _ => is_async = true,
            }
            start_index = inc_usize(start_index);
        }
        // Whatever is left is a combination that no rule here accounts for.
        if start_index != arg_index {
            return Err(Stop::Unsupported);
        }
        match diff_kind {
            b'f' => self.w("@differentiable(_forward) ")?,
            b'r' => self.w("@differentiable(reverse) ")?,
            b'l' => self.w("@differentiable(_linear) ")?,
            b'd' => self.w("@differentiable ")?,
            _ => {}
        }
        if is_sendable {
            self.w("@Sendable ")?;
        }
        if self.opts.show_function_argument_types {
            let params = self.child_req(node, arg_index)?;
            self.print_function_parameters(label_list, params, depth, true)?;
        }
        if !self.opts.show_function_return_type {
            return Ok(());
        }
        if is_async {
            self.w(" async")?;
        }
        if let Some(thrown) = thrown_error_node {
            self.p(Some(thrown), depth)?;
        }
        self.w(" -> ")?;
        if has_sending_result {
            self.w("sending ")?;
        }
        self.pc(node, inc_usize(arg_index), depth)
    }

    fn print_convention_with_mangled_c_type(
        &mut self,
        node: Id,
        convention: &str,
        depth: u32,
    ) -> P {
        self.w("@convention(")?;
        self.w(convention)?;
        let first = self.child_req(node, 0)?;
        if self.kind(first)? == Kind::ClangType {
            self.w(", mangledCType: \"")?;
            self.p(Some(first), depth)?;
            self.w("\"")?;
        }
        self.w(") ")
    }

    pub(super) fn print_impl_function_type(&mut self, func: Id, depth: u32) -> P {
        #[derive(Clone, Copy, PartialEq, PartialOrd)]
        enum State {
            Attrs,
            Inputs,
            Results,
        }
        let mut pattern_subs: N = None;
        let mut invocation_subs: N = None;
        let mut sending_result: N = None;
        let mut cur_state = State::Attrs;
        // `transitionTo`, inlined as a closure-free helper below.
        macro_rules! transition_to {
            ($new_state:expr) => {{
                let new_state: State = $new_state;
                if new_state < cur_state {
                    return Err(Stop::Malformed);
                }
                while cur_state != new_state {
                    match cur_state {
                        State::Attrs => {
                            if let Some(subs) = pattern_subs {
                                self.w("@substituted ")?;
                                self.pc(subs, 0, depth)?;
                                self.w(" ")?;
                            }
                            self.w("(")?;
                            cur_state = State::Inputs;
                        }
                        State::Inputs => {
                            self.w(") -> ")?;
                            if let Some(sending) = sending_result {
                                self.p(Some(sending), depth)?;
                                self.w(" ")?;
                            }
                            self.w("(")?;
                            cur_state = State::Results;
                        }
                        State::Results => return Err(Stop::Malformed),
                    }
                }
            }};
        }
        for &child in self.children(func)? {
            self.meter.tick()?;
            match self.kind(child)? {
                Kind::ImplParameter => {
                    if cur_state == State::Inputs {
                        self.w(", ")?;
                    }
                    transition_to!(State::Inputs);
                    self.p(Some(child), depth)?;
                }
                Kind::ImplResult | Kind::ImplYield | Kind::ImplErrorResult => {
                    if cur_state == State::Results {
                        self.w(", ")?;
                    }
                    transition_to!(State::Results);
                    self.p(Some(child), depth)?;
                }
                Kind::ImplPatternSubstitutions => pattern_subs = Some(child),
                Kind::ImplInvocationSubstitutions => invocation_subs = Some(child),
                Kind::ImplSendingResult => sending_result = Some(child),
                _ => {
                    if cur_state != State::Attrs {
                        return Err(Stop::Malformed);
                    }
                    self.p(Some(child), depth)?;
                    self.w(" ")?;
                }
            }
        }
        transition_to!(State::Results);
        self.w(")")?;
        if let Some(subs) = pattern_subs {
            self.w(" for <")?;
            let list = self.child(subs, 1)?;
            self.print_children(list, depth, None)?;
            self.w(">")?;
        }
        if let Some(subs) = invocation_subs {
            self.w(" for <")?;
            let list = self.child(subs, 0)?;
            self.print_children(list, depth, None)?;
            self.w(">")?;
        }
        Ok(())
    }

    pub(super) fn print_generic_signature(&mut self, node: Id, depth: u32) -> P {
        self.w("<")?;
        let num_children = self.num_children(node)?;
        let mut num_generic_params = 0usize;
        while num_generic_params < num_children {
            self.meter.tick()?;
            let child = self.child_req(node, num_generic_params)?;
            if self.kind(child)? != Kind::DependentGenericParamCount {
                break;
            }
            num_generic_params = inc_usize(num_generic_params);
        }
        let mut first_requirement = num_generic_params;
        while first_requirement < num_children {
            self.meter.tick()?;
            let mut child = self.child_req(node, first_requirement)?;
            if self.kind(child)? == Kind::Type {
                child = self.child_req(child, 0)?;
            }
            if self.kind(child)? != Kind::DependentGenericParamPackMarker {
                break;
            }
            first_requirement = inc_usize(first_requirement);
        }
        let mut gp_depth = 0usize;
        while gp_depth < num_generic_params {
            self.meter.tick()?;
            if gp_depth != 0 {
                self.w("><")?;
            }
            let count_node = self.child_req(node, gp_depth)?;
            let count = self.index(count_node)? & 0xFFFF_FFFF;
            let mut index = 0u64;
            while index < count {
                self.meter.tick()?;
                if index != 0 {
                    self.w(", ")?;
                }
                if index >= 128 {
                    self.w("...")?;
                    break;
                }
                if self.is_generic_param_pack(
                    node,
                    num_generic_params,
                    first_requirement,
                    gp_depth,
                    index,
                )? {
                    self.w("each ")?;
                }
                let name = generic_parameter_name(gp_depth as u64, index);
                self.w(&name)?;
                index = index.saturating_add(1);
            }
            gp_depth = inc_usize(gp_depth);
        }
        if first_requirement != num_children && self.opts.display_where_clauses {
            self.w(" where ")?;
            let mut i = first_requirement;
            while i < num_children {
                if i > first_requirement {
                    self.w(", ")?;
                }
                self.pc(node, i, depth)?;
                i = inc_usize(i);
            }
        }
        self.w(">")
    }

    fn is_generic_param_pack(
        &mut self,
        node: Id,
        num_generic_params: usize,
        first_requirement: usize,
        depth: usize,
        index: u64,
    ) -> Result<bool, Stop> {
        let mut i = num_generic_params;
        while i < first_requirement {
            self.meter.tick()?;
            let mut child = self.child_req(node, i)?;
            i = inc_usize(i);
            if self.kind(child)? != Kind::DependentGenericParamPackMarker {
                continue;
            }
            child = self.child_req(child, 0)?;
            if self.kind(child)? != Kind::Type {
                continue;
            }
            child = self.child_req(child, 0)?;
            if self.kind(child)? != Kind::DependentGenericParamType {
                continue;
            }
            let first = self.child_req(child, 0)?;
            let second = self.child_req(child, 1)?;
            if index == self.index(first)? && depth as u64 == self.index(second)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn print_function_sig_specialization_params(&mut self, node: Id, depth: u32) -> P {
        use super::parse::param_kind as pk;
        let mut idx = 0usize;
        let end = self.num_children(node)?;
        while idx < end {
            self.meter.tick()?;
            let first_child = self.child_req(node, idx)?;
            let v = self.index(first_child)? & 0xFFFF_FFFF;
            match v {
                pk::BOX_TO_VALUE | pk::BOX_TO_STACK | pk::IN_OUT_TO_OUT => {
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                }
                pk::CONSTANT_PROP_FUNCTION | pk::CONSTANT_PROP_GLOBAL => {
                    self.w("[")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w(" : ")?;
                    let payload = self.child_req(node, idx)?;
                    idx = inc_usize(idx);
                    let text = self.text(payload)?;
                    let demangled = self.demangle_symbol_as_string(text)?;
                    if demangled.is_empty() {
                        self.w(text)?;
                    } else {
                        self.w(&demangled)?;
                    }
                    self.w("]")?;
                }
                pk::CONSTANT_PROP_INTEGER | pk::CONSTANT_PROP_FLOAT => {
                    self.w("[")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w(" : ")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w("]")?;
                }
                pk::CONSTANT_PROP_STRING => {
                    self.w("[")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w(" : ")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w("'")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w("'")?;
                    self.w("]")?;
                }
                pk::CONSTANT_PROP_KEY_PATH => {
                    self.w("[")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w(" : ")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w("<")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w(",")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w(">]")?;
                }
                pk::CLOSURE_PROP => {
                    self.w("[")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w(" : ")?;
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                    self.w(", Argument Types : [")?;
                    let e = self.num_children(node)?;
                    while idx < e {
                        self.meter.tick()?;
                        let child = self.child_req(node, idx)?;
                        if self.kind(child)? != Kind::Type {
                            break;
                        }
                        self.p(Some(child), depth)?;
                        idx = inc_usize(idx);
                        if idx < e {
                            let next = self.child_req(node, idx)?;
                            if self.tree.has_text(next)? {
                                self.w(", ")?;
                            }
                        }
                    }
                    self.w("]")?;
                }
                _ => {
                    let flags = pk::OWNED_TO_GUARANTEED
                        | pk::GUARANTEED_TO_OWNED
                        | pk::SROA
                        | pk::DEAD
                        | pk::EXISTENTIAL_TO_GENERIC;
                    if v & flags == 0 {
                        return Err(Stop::Malformed);
                    }
                    self.pc(node, idx, depth)?;
                    idx = inc_usize(idx);
                }
            }
        }
        Ok(())
    }

    pub(super) fn print_specialization_prefix(
        &mut self,
        node: Id,
        description: &str,
        depth: u32,
        param_prefix: &str,
    ) -> P {
        if !self.opts.display_generic_specializations {
            if !self.specialization_prefix_printed {
                self.w("specialized ")?;
                self.specialization_prefix_printed = true;
            }
            return Ok(());
        }
        self.w(description)?;
        self.w(" <")?;
        let mut separator = "";
        let mut arg_num = 0u64;
        for &child in self.children(node)? {
            self.meter.tick()?;
            match self.kind(child)? {
                Kind::SpecializationPassID | Kind::MetatypeParamsRemoved => {}
                Kind::IsSerialized => {
                    self.w(separator)?;
                    separator = ", ";
                    self.p(Some(child), depth)?;
                }
                child_kind => {
                    if self.tree.has_children(child)? {
                        self.w(separator)?;
                        self.w(param_prefix)?;
                        separator = ", ";
                        match child_kind {
                            Kind::FunctionSignatureSpecializationParam => {
                                self.w("Arg[")?;
                                self.wnum(arg_num)?;
                                self.w("] = ")?;
                                self.print_function_sig_specialization_params(child, depth)?;
                            }
                            Kind::FunctionSignatureSpecializationReturn => {
                                self.w("Return = ")?;
                                self.print_function_sig_specialization_params(child, depth)?;
                            }
                            _ => self.p(Some(child), depth)?,
                        }
                    }
                    arg_num = arg_num.saturating_add(1);
                }
            }
        }
        self.w("> of ")
    }

    /// `demangleSymbolAsString(text)` with the default options: the reading, or the
    /// text itself when it is not a name the demangler reads.
    ///
    /// A nested name over `MAX_MANGLED_BYTES` is `Stop::Output`, the same stop
    /// as a text over `MAX_TEXT_BYTES`: both are too much text for a reading.
    /// (Node text is already capped, so a name from a node is never over it.)
    pub(super) fn demangle_symbol_as_string(&mut self, text: &str) -> Result<String, Stop> {
        if text.len() > super::MAX_MANGLED_BYTES {
            return Err(Stop::Output);
        }
        let meter = self.meter.clone();
        let (outcome, meter) = super::parse::demangle_symbol_metered(text.as_bytes(), meter);
        self.meter = meter;
        let Some((tree, root)) = outcome? else {
            return Ok(text.to_owned());
        };
        let reading = {
            let mut nested = Printer::new(&tree, Options::complete(), self.meter.clone(), self.cap);
            let reading = nested.print_root(Some(root));
            self.meter = nested.meter.clone();
            reading?
        };
        if reading.is_empty() {
            return Ok(text.to_owned());
        }
        Ok(reading)
    }

    /// `nodeToString(node)` with the default options.
    pub(super) fn node_to_string(&mut self, node: N) -> Result<String, Stop> {
        let Some(node) = node else {
            return Ok(String::new());
        };
        let mut nested = Printer::new(self.tree, Options::complete(), self.meter.clone(), self.cap);
        let reading = nested.print_root(Some(node));
        self.meter = nested.meter.clone();
        reading
    }

    // ---- print -------------------------------------------------------

    /// `NodePrinter::print`: the "postfix context" the entity printers hand back.
    pub(super) fn print(&mut self, node: N, depth: u32, as_prefix_context: bool) -> R {
        if depth > MAX_DEPTH {
            self.w("<<too complex>>")?;
            return Ok(None);
        }
        self.meter.enter()?;
        let result = self.print_node(node, depth, as_prefix_context);
        self.meter.leave();
        result
    }

    fn print_node(&mut self, node: N, depth: u32, as_prefix_context: bool) -> R {
        let Some(node) = node else {
            self.w("<null node pointer>")?;
            return Ok(None);
        };
        let kind = self.kind(node)?;
        self.print_cases(node, kind, depth, as_prefix_context)
    }
}

fn inc_usize(n: usize) -> usize {
    n.saturating_add(1)
}

pub(super) fn is_existential_type(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::ExistentialMetatype
            | Kind::ProtocolList
            | Kind::ProtocolListWithClass
            | Kind::ProtocolListWithAnyObject
    )
}

// ---- the cases of `print`, in the order of the C++ switch --------------------

type G = Result<Option<N>, Stop>;

impl<'t> Printer<'t> {
    fn outlined_two(&mut self, text: &str, node: Id, depth: u32) -> R {
        self.w(text)?;
        self.pc(node, 0, depth)?;
        if self.num_children(node)? > 1 {
            self.pc(node, 1, depth)?;
        }
        Ok(None)
    }

    fn attached_macro(&mut self, node: Id, role: &str, depth: u32, as_prefix_context: bool) -> R {
        let name_node = self.child(node, 2)?;
        let name = self.node_to_string(name_node)?;
        let extra_name = format!("{role} macro @{name} expansion #");
        let idx = self.child_req(node, 3)?;
        let extra_index = self.index(idx)? as i64 as i32;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::NoType,
            true,
            &extra_name,
            extra_index.wrapping_add(1),
            "",
        )
    }

    fn print_param_kind(&mut self, node: Id) -> P {
        use super::parse::param_kind as pk;
        let raw = self.index(node)?;
        let mut printed_option_set = false;
        if raw & pk::EXISTENTIAL_TO_GENERIC != 0 {
            printed_option_set = true;
            self.w("Existential To Protocol Constrained Generic")?;
        }
        if raw & pk::DEAD != 0 {
            if printed_option_set {
                self.w(" and ")?;
            }
            printed_option_set = true;
            self.w("Dead")?;
        }
        if raw & pk::OWNED_TO_GUARANTEED != 0 {
            if printed_option_set {
                self.w(" and ")?;
            }
            printed_option_set = true;
            self.w("Owned To Guaranteed")?;
        }
        if raw & pk::GUARANTEED_TO_OWNED != 0 {
            if printed_option_set {
                self.w(" and ")?;
            }
            printed_option_set = true;
            self.w("Guaranteed To Owned")?;
        }
        if raw & pk::SROA != 0 {
            if printed_option_set {
                self.w(" and ")?;
            }
            return self.w("Exploded");
        }
        if printed_option_set {
            return Ok(());
        }
        // `FunctionSigSpecializationParamKind(raw)` is an `unsigned`.
        match raw & 0xFFFF_FFFF {
            pk::BOX_TO_VALUE => self.w("Value Promoted from Box"),
            pk::BOX_TO_STACK => self.w("Stack Promoted from Box"),
            pk::IN_OUT_TO_OUT => self.w("InOut Converted to Out"),
            pk::CONSTANT_PROP_FUNCTION => self.w("Constant Propagated Function"),
            pk::CONSTANT_PROP_GLOBAL => self.w("Constant Propagated Global"),
            pk::CONSTANT_PROP_INTEGER => self.w("Constant Propagated Integer"),
            pk::CONSTANT_PROP_FLOAT => self.w("Constant Propagated Float"),
            pk::CONSTANT_PROP_STRING => self.w("Constant Propagated String"),
            pk::CONSTANT_PROP_KEY_PATH => self.w("Constant Propagated KeyPath"),
            pk::CLOSURE_PROP => self.w("Closure Propagated"),
            _ => Ok(()),
        }
    }
}

/// The cases that print `text`, then `print(Node->getChild(0), depth + 1)`.
fn simple_prefix(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::GenericTypeMetadataPattern => "generic type metadata pattern for ",
        Kind::Metaclass => "metaclass for ",
        Kind::ProtocolSelfConformanceDescriptor => "protocol self-conformance descriptor for ",
        Kind::ProtocolConformanceDescriptor => "protocol conformance descriptor for ",
        Kind::ProtocolConformanceDescriptorRecord => {
            "protocol conformance descriptor runtime record for "
        }
        Kind::ProtocolDescriptor => "protocol descriptor for ",
        Kind::ProtocolDescriptorRecord => "protocol descriptor runtime record for ",
        Kind::ProtocolRequirementsBaseDescriptor => "protocol requirements base descriptor for ",
        Kind::FullTypeMetadata => "full type metadata for ",
        Kind::TypeMetadata => "type metadata for ",
        Kind::TypeMetadataAccessFunction => "type metadata accessor for ",
        Kind::TypeMetadataInstantiationCache => "type metadata instantiation cache for ",
        Kind::TypeMetadataInstantiationFunction => "type metadata instantiation function for ",
        Kind::TypeMetadataSingletonInitializationCache => {
            "type metadata singleton initialization cache for "
        }
        Kind::TypeMetadataCompletionFunction => "type metadata completion function for ",
        Kind::TypeMetadataDemanglingCache => "demangling cache variable for type metadata for ",
        Kind::TypeMetadataLazyCache => "lazy cache variable for type metadata for ",
        Kind::AssociatedTypeDescriptor => "associated type descriptor for ",
        Kind::DefaultAssociatedTypeMetadataAccessor => {
            "default associated type metadata accessor for "
        }
        Kind::ClassMetadataBaseOffset => "class metadata base offset for ",
        Kind::PropertyDescriptor => "property descriptor for ",
        Kind::NominalTypeDescriptor => "nominal type descriptor for ",
        Kind::NominalTypeDescriptorRecord => "nominal type descriptor runtime record for ",
        Kind::OpaqueTypeDescriptor => "opaque type descriptor for ",
        Kind::OpaqueTypeDescriptorRecord => "opaque type descriptor runtime record for ",
        Kind::OpaqueTypeDescriptorAccessor => "opaque type descriptor accessor for ",
        Kind::OpaqueTypeDescriptorAccessorImpl => "opaque type descriptor accessor impl for ",
        Kind::OpaqueTypeDescriptorAccessorKey => "opaque type descriptor accessor key for ",
        Kind::OpaqueTypeDescriptorAccessorVar => "opaque type descriptor accessor var for ",
        Kind::CoroutineContinuationPrototype => "coroutine continuation prototype for ",
        Kind::ValueWitnessTable => "value witness table for ",
        Kind::SILBoxType => "@box ",
        Kind::EnumCase => "enum case for ",
        Kind::ReflectionMetadataBuiltinDescriptor => "reflection metadata builtin descriptor ",
        Kind::ReflectionMetadataFieldDescriptor => "reflection metadata field descriptor ",
        Kind::ReflectionMetadataAssocTypeDescriptor => {
            "reflection metadata associated type descriptor "
        }
        Kind::ReflectionMetadataSuperclassDescriptor => {
            "reflection metadata superclass descriptor "
        }
        Kind::ModuleDescriptor => "module descriptor ",
        Kind::AnonymousDescriptor => "anonymous descriptor ",
        Kind::ExtensionDescriptor => "extension descriptor ",
        Kind::CanonicalSpecializedGenericMetaclass => "specialized generic metaclass for ",
        Kind::CanonicalSpecializedGenericTypeMetadataAccessFunction => {
            "canonical specialized generic type metadata accessor for "
        }
        Kind::MetadataInstantiationCache => "metadata instantiation cache for ",
        Kind::NoncanonicalSpecializedGenericTypeMetadata => {
            "noncanonical specialized generic type metadata for "
        }
        Kind::NoncanonicalSpecializedGenericTypeMetadataCache => {
            "cache variable for noncanonical specialized generic type metadata for "
        }
        Kind::CanonicalPrespecializedGenericTypeCachingOnceToken => {
            "flag for loading of canonical specialized generic type metadata for "
        }
        Kind::Uniquable => "uniquable ",
        _ => return None,
    })
}

/// The cases that print `text` and the children with no separator (`printChildren`).
fn children_prefix(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::AssociatedTypeGenericParamRef => "generic parameter reference for associated type ",
        Kind::PackProtocolConformance => "pack protocol conformance ",
        Kind::DependentAssociatedConformance => "dependent associated conformance ",
        Kind::ProtocolConformanceRefInTypeModule => "protocol conformance ref (type's module) ",
        Kind::ProtocolConformanceRefInProtocolModule => {
            "protocol conformance ref (protocol's module) "
        }
        Kind::ProtocolConformanceRefInOtherModule => "protocol conformance ref (retroactive) ",
        _ => return None,
    })
}

/// The cases that print only when `ShortenThunk` is off.
fn thunk_text(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::MergedFunction => "merged ",
        Kind::DistributedThunk => "distributed thunk ",
        Kind::DistributedAccessor => "distributed accessor for ",
        Kind::AccessibleFunctionRecord => "accessible function runtime record for ",
        Kind::DynamicallyReplaceableFunctionKey => "dynamically replaceable key for ",
        Kind::DynamicallyReplaceableFunctionImpl => "dynamically replaceable thunk for ",
        Kind::DynamicallyReplaceableFunctionVar => "dynamically replaceable variable for ",
        Kind::BackDeploymentThunk => "back deployment thunk for ",
        _ => return None,
    })
}

fn symbolic_reference_text(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::TypeSymbolicReference => "type symbolic reference 0x",
        Kind::OpaqueTypeDescriptorSymbolicReference => "opaque type symbolic reference 0x",
        Kind::ProtocolSymbolicReference => "protocol symbolic reference 0x",
        Kind::UniqueExtendedExistentialTypeShapeSymbolicReference => {
            "unique existential shape symbolic reference 0x"
        }
        Kind::NonUniqueExtendedExistentialTypeShapeSymbolicReference => {
            "non-unique existential shape symbolic reference 0x"
        }
        Kind::ObjectiveCProtocolSymbolicReference => "objective-c protocol symbolic reference 0x",
        _ => return None,
    })
}

fn low32(value: u64) -> u64 {
    value & 0xFFFF_FFFF
}

impl<'t> Printer<'t> {
    fn last_child(&self, node: Id) -> R {
        let n = self.num_children(node)?;
        match n.checked_sub(1) {
            Some(i) => self.child(node, i),
            None => Ok(None),
        }
    }

    /// The `*it++` of a child iterator: reading past the end is undefined in C++.
    fn at(&self, node: Id, index: usize) -> Result<Id, Stop> {
        self.child_req(node, index).map_err(|_| Stop::Malformed)
    }

    fn write_hex(&mut self, value: u64) -> P {
        self.w(&format!("{value:X}"))
    }

    /// `needSpaceBeforeType`.
    fn need_space_before_type(&mut self, ty: Id) -> Result<bool, Stop> {
        let mut ty = ty;
        loop {
            self.meter.tick()?;
            match self.kind(ty)? {
                Kind::Type => ty = self.child_req(ty, 0)?,
                Kind::FunctionType
                | Kind::NoEscapeFunctionType
                | Kind::UncurriedFunctionType
                | Kind::DependentGenericType => return Ok(false),
                _ => return Ok(true),
            }
        }
    }

    fn print_abstract_storage(
        &mut self,
        node: N,
        depth: u32,
        as_prefix_context: bool,
        extra_name: &str,
    ) -> R {
        let node = node.ok_or(Stop::Malformed)?;
        match self.kind(node)? {
            Kind::Variable => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::WithColon,
                true,
                extra_name,
                -1,
                "",
            ),
            Kind::Subscript => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::WithColon,
                false,
                extra_name,
                -1,
                "subscript",
            ),
            _ => Err(Stop::Malformed),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn print_entity(
        &mut self,
        entity: Id,
        depth: u32,
        as_prefix_context: bool,
        type_pr: TypePrinting,
        has_name: bool,
        extra_name: &str,
        extra_index: i32,
        overwrite_name: &str,
    ) -> R {
        let mut entity = entity;
        let mut generic_function_type_list: N = None;
        if self.kind(entity)? == Kind::BoundGenericFunction {
            generic_function_type_list = self.child(entity, 1)?;
            entity = self.child_req(entity, 0)?;
        }
        let mut multi_word_name = extra_name.contains(' ');
        let local_name = self.entity_has_local_name(entity, has_name)?;
        if local_name && self.opts.display_local_name_contexts {
            multi_word_name = true;
        }
        if as_prefix_context && (type_pr != TypePrinting::NoType || multi_word_name) {
            return Ok(Some(entity));
        }
        let (postfix_context, show_context) =
            self.print_entity_context(entity, depth, multi_word_name)?;
        let mut postfix_context = postfix_context;
        let _ = show_context;
        let extra_done = if has_name || !overwrite_name.is_empty() {
            self.print_entity_name(
                entity,
                depth,
                multi_word_name,
                extra_name,
                extra_index,
                overwrite_name,
            )?
        } else {
            false
        };
        let (extra_name, extra_index) = if extra_done {
            ("", -1)
        } else {
            (extra_name, extra_index)
        };
        if !extra_name.is_empty() {
            self.w(extra_name)?;
            if extra_index >= 0 {
                self.wnum(u64::try_from(extra_index).unwrap_or(0))?;
            }
        }
        if type_pr != TypePrinting::NoType {
            let proceed = self.print_entity_type_block(
                entity,
                depth,
                type_pr,
                multi_word_name,
                generic_function_type_list,
            )?;
            if !proceed {
                return Ok(None);
            }
        }
        if !as_prefix_context
            && postfix_context.is_some()
            && (!local_name || self.opts.display_local_name_contexts)
        {
            if matches!(
                self.kind(entity)?,
                Kind::DefaultArgumentInitializer
                    | Kind::Initializer
                    | Kind::PropertyWrapperBackingInitializer
                    | Kind::PropertyWrapperInitFromProjectedValue
            ) {
                self.w(" of ")?;
            } else {
                self.w(" in ")?;
            }
            self.print(postfix_context, inc(depth), false)?;
            postfix_context = None;
        }
        Ok(postfix_context)
    }

    fn entity_has_local_name(&self, entity: Id, has_name: bool) -> Result<bool, Stop> {
        if !has_name {
            return Ok(false);
        }
        let name = self.child_req(entity, 1)?;
        Ok(self.kind(name)? == Kind::LocalDeclName)
    }

    /// The context part of `printEntity`: the postfix context, if one is left.
    fn print_entity_context(
        &mut self,
        entity: Id,
        depth: u32,
        multi_word_name: bool,
    ) -> Result<(N, bool), Stop> {
        let context = self.child(entity, 0)?;
        let show_context = if self.opts.qualify_entities {
            self.print_context(context.ok_or(Stop::Malformed)?)?
        } else {
            false
        };
        if !show_context {
            return Ok((None, false));
        }
        if multi_word_name {
            return Ok((context, true));
        }
        let current_pos = self.out.len();
        let postfix_context = self.print(context, inc(depth), true)?;
        if self.out.len() != current_pos {
            self.w(".")?;
        }
        Ok((postfix_context, true))
    }

    /// The name part of `printEntity`. True when it used up the extra name.
    fn print_entity_name(
        &mut self,
        entity: Id,
        depth: u32,
        multi_word_name: bool,
        extra_name: &str,
        extra_index: i32,
        overwrite_name: &str,
    ) -> Result<bool, Stop> {
        let mut extra_name = extra_name;
        let mut extra_done = false;
        if !extra_name.is_empty() && multi_word_name {
            self.w(extra_name)?;
            if extra_index >= 0 {
                self.wnum(u64::try_from(extra_index).unwrap_or(0))?;
            }
            self.w(" of ")?;
            extra_name = "";
            extra_done = true;
        }
        let current_pos = self.out.len();
        if !overwrite_name.is_empty() {
            self.w(overwrite_name)?;
        } else {
            let name = self.child_req(entity, 1)?;
            if self.kind(name)? != Kind::PrivateDeclName {
                self.print(Some(name), inc(depth), false)?;
            }
            if let Some(private_name) = self.get_child_if(entity, Kind::PrivateDeclName)? {
                self.print(Some(private_name), inc(depth), false)?;
            }
        }
        if self.out.len() != current_pos && !extra_name.is_empty() {
            self.w(".")?;
        }
        Ok(extra_done)
    }

    /// The type part of `printEntity`. False when the entity is malformed.
    fn print_entity_type_block(
        &mut self,
        entity: Id,
        depth: u32,
        type_pr: TypePrinting,
        multi_word_name: bool,
        generic_function_type_list: N,
    ) -> Result<bool, Stop> {
        let Some(type_node) = self.get_child_if(entity, Kind::Type)? else {
            self.set_invalid();
            return Ok(false);
        };
        let ty = self.child(type_node, 0)?;
        let mut type_pr = type_pr;
        if type_pr == TypePrinting::FunctionStyle {
            let mut t = ty.ok_or(Stop::Malformed)?;
            while self.kind(t)? == Kind::DependentGenericType {
                self.meter.tick()?;
                let second = self.child_req(t, 1)?;
                t = self.child_req(second, 0)?;
            }
            if !matches!(
                self.kind(t)?,
                Kind::FunctionType
                    | Kind::NoEscapeFunctionType
                    | Kind::UncurriedFunctionType
                    | Kind::CFunctionPointer
                    | Kind::ThinFunctionType
            ) {
                type_pr = TypePrinting::WithColon;
            }
        }
        if type_pr == TypePrinting::WithColon {
            if self.opts.display_entity_types {
                self.w(" : ")?;
                self.print_entity_type(entity, ty, generic_function_type_list, depth)?;
            }
            return Ok(true);
        }
        let show = match self.kind(entity)? {
            Kind::ExplicitClosure | Kind::ImplicitClosure => self.opts.show_closure_signature,
            _ => true,
        };
        if show {
            if multi_word_name || self.need_space_before_type(ty.ok_or(Stop::Malformed)?)? {
                self.w(" ")?;
            }
            self.print_entity_type(entity, ty, generic_function_type_list, depth)?;
        }
        Ok(true)
    }

    fn print_entity_type(
        &mut self,
        entity: Id,
        ty: N,
        generic_function_type_list: N,
        depth: u32,
    ) -> P {
        let label_list = self.get_child_if(entity, Kind::LabelList)?;
        if label_list.is_some() || generic_function_type_list.is_some() {
            if let Some(list) = generic_function_type_list {
                self.w("<")?;
                self.print_children(Some(list), depth, Some(", "))?;
                self.w(">")?;
            }
            let mut ty = ty.ok_or(Stop::Malformed)?;
            if self.kind(ty)? == Kind::DependentGenericType {
                if generic_function_type_list.is_none() {
                    self.pc(ty, 0, depth)?;
                }
                let dependent_type = self.child_req(ty, 1)?;
                if self.need_space_before_type(dependent_type)? {
                    self.w(" ")?;
                }
                ty = self.child_req(dependent_type, 0)?;
            }
            self.print_function_type(label_list, ty, depth)
        } else {
            self.print(ty, inc(depth), false)?;
            Ok(())
        }
    }

    fn is_class_type(&self, node: N) -> Result<bool, Stop> {
        Ok(self.kind(node.ok_or(Stop::Malformed)?)? == Kind::Class)
    }

    fn differentiability_kind(&mut self, raw: u64) -> P {
        match raw & 0xFF {
            0x66 => self.w("forward-mode"),
            0x72 => self.w("reverse-mode"),
            0x64 => self.w("normal"),
            0x6C => self.w("linear"),
            0 => Err(Stop::Malformed),
            _ => Ok(()),
        }
    }
}

fn storage_name(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::OwningAddressor => "owningAddressor",
        Kind::OwningMutableAddressor => "owningMutableAddressor",
        Kind::NativeOwningAddressor => "nativeOwningAddressor",
        Kind::NativeOwningMutableAddressor => "nativeOwningMutableAddressor",
        Kind::NativePinningAddressor => "nativePinningAddressor",
        Kind::NativePinningMutableAddressor => "nativePinningMutableAddressor",
        Kind::UnsafeAddressor => "unsafeAddressor",
        Kind::UnsafeMutableAddressor => "unsafeMutableAddressor",
        Kind::GlobalGetter | Kind::Getter => "getter",
        Kind::Setter => "setter",
        Kind::MaterializeForSet => "materializeForSet",
        Kind::WillSet => "willset",
        Kind::DidSet => "didset",
        Kind::ReadAccessor => "read",
        Kind::ModifyAccessor => "modify",
        Kind::InitAccessor => "init",
        _ => return None,
    })
}

impl<'t> Printer<'t> {}

impl<'t> Printer<'t> {
    fn print_cases(
        &mut self,
        node: Id,
        kind: Kind,
        depth: u32,
        as_prefix_context: bool,
    ) -> Result<N, Stop> {
        if let Some(result) = self.print_head_b(node, kind, depth, as_prefix_context)? {
            return Ok(result);
        }
        if let Some(result) = self.print_head_c(node, kind, depth, as_prefix_context)? {
            return Ok(result);
        }
        match chunk_index(kind) {
            0 => self.print_chunk_a0(node, kind, depth, as_prefix_context),
            1 => self.print_chunk_a1(node, kind, depth, as_prefix_context),
            2 => self.print_chunk_a2(node, kind, depth, as_prefix_context),
            3 => self.print_chunk_a3(node, kind, depth, as_prefix_context),
            4 => self.print_chunk_a4(node, kind, depth, as_prefix_context),
            5 => self.print_chunk_a5(node, kind, depth, as_prefix_context),
            6 => self.print_chunk_a6(node, kind, depth, as_prefix_context),
            7 => self.print_chunk_a7(node, kind, depth, as_prefix_context),
            8 => self.print_chunk_a8(node, kind, depth, as_prefix_context),
            9 => self.print_chunk_a9(node, kind, depth, as_prefix_context),
            10 => self.print_chunk_a10(node, kind, depth, as_prefix_context),
            11 => self.print_chunk_a11(node, kind, depth, as_prefix_context),
            12 => self.print_chunk_a12(node, kind, depth, as_prefix_context),
            13 => self.print_chunk_a13(node, kind, depth, as_prefix_context),
            14 => self.print_chunk_a14(node, kind, depth, as_prefix_context),
            15 => self.print_chunk_b0(node, kind, depth, as_prefix_context),
            16 => self.print_chunk_b1(node, kind, depth, as_prefix_context),
            17 => self.print_chunk_b2(node, kind, depth, as_prefix_context),
            18 => self.print_chunk_b3(node, kind, depth, as_prefix_context),
            19 => self.print_chunk_c0(node, kind, depth, as_prefix_context),
            20 => self.print_chunk_c1(node, kind, depth, as_prefix_context),
            21 => self.print_chunk_c2(node, kind, depth, as_prefix_context),
            22 => self.print_chunk_c3(node, kind, depth, as_prefix_context),
            23 => self.print_chunk_c4(node, kind, depth, as_prefix_context),
            24 => self.print_chunk_c5(node, kind, depth, as_prefix_context),
            25 => self.print_chunk_c6(node, kind, depth, as_prefix_context),
            26 => self.print_chunk_c7(node, kind, depth, as_prefix_context),
            27 => self.print_chunk_c8(node, kind, depth, as_prefix_context),
            _ => Err(Stop::Unsupported),
        }
    }

    #[allow(unused_variables)]
    fn print_chunk_a0(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::Static => self.text_child0("static ", node, depth)?,
            Kind::AsyncRemoved => self.text_child0("async demotion of ", node, depth)?,
            Kind::CurryThunk => self.text_child0("curry thunk of ", node, depth)?,
            Kind::DispatchThunk => self.text_child0("dispatch thunk of ", node, depth)?,
            Kind::MethodDescriptor => self.text_child0("method descriptor for ", node, depth)?,
            Kind::MethodLookupFunction => {
                self.text_child0("method lookup function for ", node, depth)?
            }
            Kind::ObjCMetadataUpdateFunction => {
                self.text_child0("ObjC metadata update function for ", node, depth)?
            }
            Kind::ObjCResilientClassStub => {
                self.text_child0("ObjC resilient class stub for ", node, depth)?
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a1(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::FullObjCResilientClassStub => {
                self.text_child0("full ObjC resilient class stub for ", node, depth)?
            }
            Kind::OutlinedBridgedMethod => self.arm_a1(node, kind, depth, as_prefix_context)?,
            Kind::OutlinedCopy => self.outlined_two("outlined copy of ", node, depth)?,
            Kind::OutlinedConsume => self.outlined_two("outlined consume of ", node, depth)?,
            Kind::OutlinedRetain => self.text_child0("outlined retain of ", node, depth)?,
            Kind::OutlinedRelease => self.text_child0("outlined release of ", node, depth)?,
            Kind::OutlinedInitializeWithTake => {
                self.text_child0("outlined init with take of ", node, depth)?
            }
            Kind::OutlinedInitializeWithCopy | Kind::OutlinedInitializeWithCopyNoValueWitness => {
                self.text_child0("outlined init with copy of ", node, depth)?
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a2(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::OutlinedAssignWithTake | Kind::OutlinedAssignWithTakeNoValueWitness => {
                self.text_child0("outlined assign with take of ", node, depth)?
            }
            Kind::OutlinedAssignWithCopy | Kind::OutlinedAssignWithCopyNoValueWitness => {
                self.text_child0("outlined assign with copy of ", node, depth)?
            }
            Kind::OutlinedDestroy | Kind::OutlinedDestroyNoValueWitness => {
                self.text_child0("outlined destroy of ", node, depth)?
            }
            Kind::OutlinedEnumProjectDataForLoad => {
                self.text_child0("outlined enum project data for load of ", node, depth)?
            }
            Kind::OutlinedEnumTagStore => {
                self.text_child0("outlined enum tag store of ", node, depth)?
            }
            Kind::OutlinedEnumGetTag => {
                self.text_child0("outlined enum get tag of ", node, depth)?
            }
            Kind::OutlinedVariable => self.arm_a2(node, kind, depth, as_prefix_context)?,
            Kind::OutlinedReadOnlyObject => self.arm_a3(node, kind, depth, as_prefix_context)?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a3(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::Directness => self.arm_a4(node, kind, depth, as_prefix_context)?,
            Kind::AnonymousContext => self.arm_a5(node, kind, depth, as_prefix_context)?,
            Kind::Extension => self.arm_a6(node, kind, depth, as_prefix_context)?,
            Kind::Variable => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::WithColon,
                true,
                "",
                -1,
                "",
            )?,
            Kind::Function | Kind::BoundGenericFunction => {
                self.arm_a7(node, kind, depth, as_prefix_context)?
            }
            Kind::Subscript => self.arm_a8(node, kind, depth, as_prefix_context)?,
            Kind::Macro => self.arm_a9(node, kind, depth, as_prefix_context)?,
            Kind::AccessorAttachedMacroExpansion => {
                self.attached_macro(node, "accessor", depth, as_prefix_context)?
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a4(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::MemberAttributeAttachedMacroExpansion => {
                self.attached_macro(node, "memberAttribute", depth, as_prefix_context)?
            }
            Kind::MemberAttachedMacroExpansion => {
                self.attached_macro(node, "member", depth, as_prefix_context)?
            }
            Kind::PeerAttachedMacroExpansion => {
                self.attached_macro(node, "peer", depth, as_prefix_context)?
            }
            Kind::ConformanceAttachedMacroExpansion => {
                self.attached_macro(node, "conformance", depth, as_prefix_context)?
            }
            Kind::ExtensionAttachedMacroExpansion => {
                self.attached_macro(node, "extension", depth, as_prefix_context)?
            }
            Kind::PreambleAttachedMacroExpansion => {
                self.attached_macro(node, "preamble", depth, as_prefix_context)?
            }
            Kind::BodyAttachedMacroExpansion => {
                self.attached_macro(node, "body", depth, as_prefix_context)?
            }
            Kind::FreestandingMacroExpansion => {
                self.arm_a10(node, kind, depth, as_prefix_context)?
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a5(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::MacroExpansionLoc => self.arm_a11(node, kind, depth, as_prefix_context)?,
            Kind::MacroExpansionUniqueName => self.arm_a12(node, kind, depth, as_prefix_context)?,
            Kind::GenericTypeParamDecl => self.arm_a13(node, kind, depth, as_prefix_context)?,
            Kind::ExplicitClosure | Kind::ImplicitClosure => {
                self.arm_a14(node, kind, depth, as_prefix_context)?
            }
            Kind::Global => {
                self.print_children(Some(node), depth, None)?;
                done
            }
            Kind::Suffix => self.arm_a15(node, kind, depth, as_prefix_context)?,
            Kind::Initializer => self.arm_a16(node, kind, depth, as_prefix_context)?,
            Kind::PropertyWrapperBackingInitializer => {
                self.arm_a17(node, kind, depth, as_prefix_context)?
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a6(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::PropertyWrapperInitFromProjectedValue => {
                self.arm_a18(node, kind, depth, as_prefix_context)?
            }
            Kind::DefaultArgumentInitializer => {
                self.arm_a19(node, kind, depth, as_prefix_context)?
            }
            Kind::Type => {
                self.pc(node, 0, depth)?;
                done
            }
            // Never made by the `$s` parser: a name that has one is not read.
            Kind::DeclContext => return Err(Stop::Unsupported),
            Kind::TypeMangling => self.arm_a20(node, kind, depth, as_prefix_context)?,
            Kind::Class
            | Kind::Structure
            | Kind::Enum
            | Kind::Protocol
            | Kind::TypeAlias
            | Kind::OtherNominalType => self.arm_a21(node, kind, depth, as_prefix_context)?,
            Kind::LocalDeclName => self.arm_a22(node, kind, depth, as_prefix_context)?,
            Kind::PrivateDeclName => self.arm_a23(node, kind, depth, as_prefix_context)?,
            Kind::RelatedEntityDeclName => self.arm_a24(node, kind, depth, as_prefix_context)?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a7(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::Module => self.arm_a25(node, kind, depth, as_prefix_context)?,
            Kind::Identifier | Kind::ClangType | Kind::BuiltinTypeName => {
                let text = self.text(node)?;
                self.w(text)?;
                done
            }
            Kind::Index | Kind::Number | Kind::SpecializationPassID => {
                let index = self.index(node)?;
                self.wnum(index)?;
                done
            }
            Kind::UnknownIndex => {
                self.w("unknown index")?;
                done
            }
            Kind::FunctionType
            | Kind::UncurriedFunctionType
            | Kind::NoEscapeFunctionType
            | Kind::AutoClosureType
            | Kind::EscapingAutoClosureType
            | Kind::ThinFunctionType
            | Kind::CFunctionPointer
            | Kind::ObjCBlock
            | Kind::EscapingObjCBlock => self.arm_a26(node, kind, depth, as_prefix_context)?,
            Kind::ArgumentTuple => {
                let show = self.opts.show_function_argument_types;
                self.print_function_parameters(None, node, depth, show)?;
                done
            }
            Kind::Tuple => self.arm_a27(node, kind, depth, as_prefix_context)?,
            Kind::TupleElement => self.arm_a28(node, kind, depth, as_prefix_context)?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a8(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::TupleElementName => self.arm_a29(node, kind, depth, as_prefix_context)?,
            Kind::Pack => self.arm_a30(node, kind, depth, as_prefix_context)?,
            Kind::SILPackDirect | Kind::SILPackIndirect => {
                self.arm_a31(node, kind, depth, as_prefix_context)?
            }
            Kind::PackExpansion => self.text_child0("repeat ", node, depth)?,
            Kind::PackElement => self.arm_a32(node, kind, depth, as_prefix_context)?,
            Kind::PackElementLevel => self.arm_a33(node, kind, depth, as_prefix_context)?,
            Kind::ReturnType => self.arm_a34(node, kind, depth, as_prefix_context)?,
            Kind::RetroactiveConformance => self.arm_a35(node, kind, depth, as_prefix_context)?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a9(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::Weak => self.text_child0("weak ", node, depth)?,
            Kind::Unowned => self.text_child0("unowned ", node, depth)?,
            Kind::Unmanaged => self.text_child0("unowned(unsafe) ", node, depth)?,
            Kind::InOut => self.text_child0("inout ", node, depth)?,
            Kind::Isolated => self.text_child0("isolated ", node, depth)?,
            Kind::Sending => self.text_child0("sending ", node, depth)?,
            Kind::CompileTimeConst => self.text_child0("_const ", node, depth)?,
            Kind::Shared => self.text_child0("__shared ", node, depth)?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a10(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::Owned => self.text_child0("__owned ", node, depth)?,
            Kind::NoDerivative => self.text_child0("@noDerivative ", node, depth)?,
            Kind::ParamLifetimeDependence => self.arm_a36(node, kind, depth, as_prefix_context)?,
            Kind::SelfLifetimeDependence => self.arm_a37(node, kind, depth, as_prefix_context)?,
            Kind::NonObjCAttribute => {
                self.w("@nonobjc ")?;
                done
            }
            Kind::ObjCAttribute => {
                self.w("@objc ")?;
                done
            }
            Kind::DirectMethodReferenceAttribute => {
                self.w("super ")?;
                done
            }
            Kind::DynamicAttribute => {
                self.w("dynamic ")?;
                done
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a11(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            // Never made by the `$s` parser: a name that has one is not read.
            Kind::VTableAttribute => return Err(Stop::Unsupported),
            Kind::FunctionSignatureSpecialization => {
                self.print_specialization_prefix(
                    node,
                    "function signature specialization",
                    depth,
                    "",
                )?;
                done
            }
            Kind::GenericPartialSpecialization => {
                self.arm_a38(node, kind, depth, as_prefix_context)?
            }
            Kind::GenericPartialSpecializationNotReAbstracted => {
                self.arm_a39(node, kind, depth, as_prefix_context)?
            }
            Kind::GenericSpecialization | Kind::GenericSpecializationInResilienceDomain => {
                self.print_specialization_prefix(node, "generic specialization", depth, "")?;
                done
            }
            Kind::GenericSpecializationPrespecialized => {
                self.print_specialization_prefix(node, "generic pre-specialization", depth, "")?;
                done
            }
            Kind::GenericSpecializationNotReAbstracted => {
                self.arm_a40(node, kind, depth, as_prefix_context)?
            }
            Kind::InlinedGenericFunction => {
                self.print_specialization_prefix(node, "inlined generic function", depth, "")?;
                done
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a12(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::IsSerialized => {
                self.w("serialized")?;
                done
            }
            Kind::MetatypeParamsRemoved => {
                self.w("metatypes-removed")?;
                done
            }
            Kind::GenericSpecializationParam => {
                self.arm_a41(node, kind, depth, as_prefix_context)?
            }
            Kind::FunctionSignatureSpecializationReturn
            | Kind::FunctionSignatureSpecializationParam => {
                self.arm_a42(node, kind, depth, as_prefix_context)?
            }
            Kind::FunctionSignatureSpecializationParamPayload => {
                self.arm_a43(node, kind, depth, as_prefix_context)?
            }
            Kind::FunctionSignatureSpecializationParamKind => {
                self.print_param_kind(node)?;
                done
            }
            Kind::BuiltinTupleType => {
                self.w("Builtin.TheTupleType")?;
                done
            }
            Kind::InfixOperator | Kind::PrefixOperator | Kind::PostfixOperator => {
                self.arm_a44(node, kind, depth, as_prefix_context)?
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a13(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::LazyProtocolWitnessTableAccessor => {
                self.arm_a45(node, kind, depth, as_prefix_context)?
            }
            Kind::LazyProtocolWitnessTableCacheVariable => {
                self.arm_a46(node, kind, depth, as_prefix_context)?
            }
            Kind::ProtocolSelfConformanceWitnessTable => {
                self.text_child0("protocol self-conformance witness table for ", node, depth)?
            }
            Kind::ProtocolWitnessTableAccessor => {
                self.text_child0("protocol witness table accessor for ", node, depth)?
            }
            Kind::ProtocolWitnessTable => {
                self.text_child0("protocol witness table for ", node, depth)?
            }
            Kind::ProtocolWitnessTablePattern => {
                self.text_child0("protocol witness table pattern for ", node, depth)?
            }
            Kind::GenericProtocolWitnessTable => {
                self.text_child0("generic protocol witness table for ", node, depth)?
            }
            Kind::GenericProtocolWitnessTableInstantiationFunction => self.text_child0(
                "instantiation function for generic protocol witness table for ",
                node,
                depth,
            )?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_a14(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::ResilientProtocolWitnessTable => {
                self.text_child0("resilient protocol witness table for ", node, depth)?
            }
            Kind::VTableThunk => self.arm_a47(node, kind, depth, as_prefix_context)?,
            Kind::ProtocolSelfConformanceWitness => {
                self.text_child0("protocol self-conformance witness for ", node, depth)?
            }
            Kind::ProtocolWitness => self.arm_a48(node, kind, depth, as_prefix_context)?,
            Kind::PartialApplyForwarder | Kind::PartialApplyObjCForwarder => {
                self.arm_a49(node, kind, depth, as_prefix_context)?
            }
            Kind::KeyPathGetterThunkHelper | Kind::KeyPathSetterThunkHelper => {
                self.arm_a50(node, kind, depth, as_prefix_context)?
            }
            Kind::KeyPathEqualsThunkHelper | Kind::KeyPathHashThunkHelper => {
                self.arm_a51(node, kind, depth, as_prefix_context)?
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_head_b(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> G {
        let done: N = None;
        if let Some(text) = simple_prefix(kind) {
            return Ok(Some(self.text_child0(text, node, depth)?));
        }
        if let Some(text) = children_prefix(kind) {
            self.w(text)?;
            self.print_children(Some(node), depth, None)?;
            return Ok(Some(done));
        }
        if let Some(text) = thunk_text(kind) {
            if !self.opts.shorten_thunk {
                self.w(text)?;
            }
            return Ok(Some(done));
        }
        if let Some(text) = symbolic_reference_text(kind) {
            self.w(text)?;
            let index = self.index(node)?;
            self.write_hex(index)?;
            return Ok(Some(done));
        }
        Ok(None)
    }

    #[allow(unused_variables)]
    fn print_chunk_b0(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::FieldOffset => self.arm_b52(node, kind, depth, as_prefix_context)?,
            Kind::ReabstractionThunk | Kind::ReabstractionThunkHelper => {
                self.arm_b53(node, kind, depth, as_prefix_context)?
            }
            Kind::ReabstractionThunkHelperWithGlobalActor => {
                self.arm_b54(node, kind, depth, as_prefix_context)?
            }
            Kind::ReabstractionThunkHelperWithSelf => {
                self.arm_b55(node, kind, depth, as_prefix_context)?
            }
            Kind::AutoDiffFunction | Kind::AutoDiffDerivativeVTableThunk => {
                self.arm_b56(node, kind, depth, as_prefix_context)?
            }
            Kind::AutoDiffSelfReorderingReabstractionThunk => {
                self.arm_b57(node, kind, depth, as_prefix_context)?
            }
            Kind::AutoDiffSubsetParametersThunk => {
                self.arm_b58(node, kind, depth, as_prefix_context)?
            }
            Kind::AutoDiffFunctionKind => self.arm_b59(node, kind, depth, as_prefix_context)?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_b1(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::DifferentiabilityWitness => self.arm_b60(node, kind, depth, as_prefix_context)?,
            Kind::IndexSubset => self.arm_b61(node, kind, depth, as_prefix_context)?,
            Kind::BackDeploymentFallback => {
                self.w("back deployment fallback for ")?;
                done
            }
            Kind::AssociatedConformanceDescriptor | Kind::DefaultAssociatedConformanceAccessor => {
                self.arm_b62(node, kind, depth, as_prefix_context)?
            }
            Kind::AssociatedTypeMetadataAccessor => {
                self.arm_b63(node, kind, depth, as_prefix_context)?
            }
            Kind::BaseConformanceDescriptor => {
                self.arm_b64(node, kind, depth, as_prefix_context)?
            }
            Kind::AssociatedTypeWitnessTableAccessor => {
                self.arm_b65(node, kind, depth, as_prefix_context)?
            }
            Kind::BaseWitnessTableAccessor => self.arm_b66(node, kind, depth, as_prefix_context)?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_b2(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::ValueWitness => self.arm_b67(node, kind, depth, as_prefix_context)?,
            Kind::BoundGenericClass
            | Kind::BoundGenericStructure
            | Kind::BoundGenericEnum
            | Kind::BoundGenericProtocol
            | Kind::BoundGenericOtherNominalType
            | Kind::BoundGenericTypeAlias => self.arm_b68(node, kind, depth, as_prefix_context)?,
            Kind::DynamicSelf | Kind::ConstrainedExistentialSelf => {
                self.w("Self")?;
                done
            }
            Kind::Metatype => self.arm_b69(node, kind, depth, as_prefix_context)?,
            Kind::ConstrainedExistential => self.arm_b70(node, kind, depth, as_prefix_context)?,
            Kind::ConstrainedExistentialRequirementList => {
                self.print_children(Some(node), depth, Some(", "))?;
                done
            }
            Kind::ExistentialMetatype => self.arm_b71(node, kind, depth, as_prefix_context)?,
            Kind::MetatypeRepresentation => {
                let text = self.text(node)?;
                self.w(text)?;
                done
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_b3(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::AssociatedTypeRef => self.arm_b72(node, kind, depth, as_prefix_context)?,
            Kind::ProtocolList => self.arm_b73(node, kind, depth, as_prefix_context)?,
            Kind::ProtocolListWithClass => self.arm_b74(node, kind, depth, as_prefix_context)?,
            Kind::ProtocolListWithAnyObject => {
                self.arm_b75(node, kind, depth, as_prefix_context)?
            }
            // `AssociatedType` is never made by the `$s` parser: not read.
            Kind::AssociatedType => return Err(Stop::Unsupported),
            Kind::OpaqueReturnTypeIndex | Kind::OpaqueReturnTypeParent => done,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_head_c(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> G {
        let done: N = None;
        if let Some(name) = storage_name(kind) {
            let first = self.child(node, 0)?;
            return Ok(Some(self.print_abstract_storage(
                first,
                depth,
                as_prefix_context,
                name,
            )?));
        }
        Ok(None)
    }

    #[allow(unused_variables)]
    fn print_chunk_c0(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::Allocator => self.arm_c76(node, kind, depth, as_prefix_context)?,
            Kind::Constructor => self.arm_c77(node, kind, depth, as_prefix_context)?,
            Kind::Destructor => self.arm_c78(node, kind, depth, as_prefix_context)?,
            Kind::Deallocator => self.arm_c79(node, kind, depth, as_prefix_context)?,
            Kind::IVarInitializer => self.arm_c80(node, kind, depth, as_prefix_context)?,
            Kind::IVarDestroyer => self.arm_c81(node, kind, depth, as_prefix_context)?,
            Kind::ProtocolConformance => self.arm_c82(node, kind, depth, as_prefix_context)?,
            Kind::TypeList => {
                self.print_children(Some(node), depth, None)?;
                done
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_c1(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::LabelList => done,
            Kind::ImplDifferentiabilityKind => {
                self.arm_c83(node, kind, depth, as_prefix_context)?
            }
            Kind::ImplEscaping => {
                self.w("@escaping")?;
                done
            }
            Kind::ImplErasedIsolation => {
                self.w("@isolated(any)")?;
                done
            }
            Kind::ImplSendingResult => {
                self.w("sending")?;
                done
            }
            Kind::ImplConvention | Kind::ImplFunctionAttribute => {
                let text = self.text(node)?;
                self.w(text)?;
                done
            }
            Kind::ImplParameterResultDifferentiability | Kind::ImplParameterSending => {
                self.arm_c84(node, kind, depth, as_prefix_context)?
            }
            Kind::ImplFunctionConvention => self.arm_c85(node, kind, depth, as_prefix_context)?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_c2(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::ImplFunctionConventionName => {
                self.arm_c86(node, kind, depth, as_prefix_context)?
            }
            Kind::ImplErrorResult => {
                self.w("@error ")?;
                self.print_children(Some(node), depth, Some(" "))?;
                done
            }
            Kind::ImplYield => {
                self.w("@yields ")?;
                self.print_children(Some(node), depth, Some(" "))?;
                done
            }
            Kind::ImplParameter | Kind::ImplResult => {
                self.arm_c87(node, kind, depth, as_prefix_context)?
            }
            Kind::ImplFunctionType => {
                self.print_impl_function_type(node, depth)?;
                done
            }
            Kind::ImplInvocationSubstitutions => {
                self.arm_c88(node, kind, depth, as_prefix_context)?
            }
            Kind::ImplPatternSubstitutions => self.arm_c89(node, kind, depth, as_prefix_context)?,
            Kind::ErrorType => {
                self.w("<ERROR TYPE>")?;
                done
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_c3(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::DependentPseudogenericSignature | Kind::DependentGenericSignature => {
                self.print_generic_signature(node, depth)?;
                done
            }
            Kind::DependentGenericParamCount | Kind::DependentGenericParamPackMarker => {
                self.arm_c90(node, kind, depth, as_prefix_context)?
            }
            Kind::DependentGenericConformanceRequirement => {
                self.arm_c91(node, kind, depth, as_prefix_context)?
            }
            Kind::DependentGenericInverseConformanceRequirement => {
                self.arm_c92(node, kind, depth, as_prefix_context)?
            }
            Kind::DependentGenericLayoutRequirement => {
                self.arm_c93(node, kind, depth, as_prefix_context)?
            }
            Kind::DependentGenericSameTypeRequirement => {
                self.arm_c94(node, kind, depth, as_prefix_context)?
            }
            Kind::DependentGenericSameShapeRequirement => {
                self.arm_c95(node, kind, depth, as_prefix_context)?
            }
            Kind::DependentGenericParamType => {
                self.arm_c96(node, kind, depth, as_prefix_context)?
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_c4(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::DependentGenericType => self.arm_c97(node, kind, depth, as_prefix_context)?,
            Kind::DependentMemberType => self.arm_c98(node, kind, depth, as_prefix_context)?,
            Kind::DependentAssociatedTypeRef => {
                self.arm_c99(node, kind, depth, as_prefix_context)?
            }
            Kind::ConcurrentFunctionType => {
                self.w("@Sendable ")?;
                done
            }
            Kind::DifferentiableFunctionType => {
                self.arm_c100(node, kind, depth, as_prefix_context)?
            }
            Kind::GlobalActorFunctionType => self.arm_c101(node, kind, depth, as_prefix_context)?,
            Kind::IsolatedAnyFunctionType => {
                self.w("@isolated(any) ")?;
                done
            }
            Kind::SendingResultFunctionType => {
                self.w("sending ")?;
                done
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_c5(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::AsyncAnnotation => {
                self.w(" async")?;
                done
            }
            Kind::ThrowsAnnotation => {
                self.w(" throws")?;
                done
            }
            Kind::TypedThrowsAnnotation => self.arm_c102(node, kind, depth, as_prefix_context)?,
            Kind::EmptyList => {
                self.w(" empty-list ")?;
                done
            }
            Kind::FirstElementMarker => {
                self.w(" first-element-marker ")?;
                done
            }
            Kind::VariadicMarker => {
                self.w(" variadic-marker ")?;
                done
            }
            Kind::SILBoxTypeWithLayout => self.arm_c103(node, kind, depth, as_prefix_context)?,
            Kind::SILBoxLayout => self.arm_c104(node, kind, depth, as_prefix_context)?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_c6(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::SILBoxImmutableField | Kind::SILBoxMutableField => {
                self.arm_c105(node, kind, depth, as_prefix_context)?
            }
            Kind::AssocTypePath => {
                self.print_children(Some(node), depth, Some("."))?;
                done
            }
            Kind::AnyProtocolConformanceList => {
                self.arm_c106(node, kind, depth, as_prefix_context)?
            }
            Kind::ConcreteProtocolConformance => {
                self.arm_c107(node, kind, depth, as_prefix_context)?
            }
            Kind::DependentProtocolConformanceAssociated
            | Kind::DependentProtocolConformanceInherited
            | Kind::DependentProtocolConformanceRoot => {
                self.arm_c108(node, kind, depth, as_prefix_context)?
            }
            Kind::SugaredOptional => self.arm_c109(node, kind, depth, as_prefix_context)?,
            Kind::SugaredArray => self.arm_c110(node, kind, depth, as_prefix_context)?,
            Kind::SugaredDictionary => self.arm_c111(node, kind, depth, as_prefix_context)?,
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_c7(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::SugaredParen => self.arm_c112(node, kind, depth, as_prefix_context)?,
            Kind::OpaqueReturnType => {
                self.w("some")?;
                done
            }
            Kind::OpaqueReturnTypeOf => self.arm_c113(node, kind, depth, as_prefix_context)?,
            Kind::OpaqueType => self.arm_c114(node, kind, depth, as_prefix_context)?,
            Kind::AccessorFunctionReference => {
                self.arm_c115(node, kind, depth, as_prefix_context)?
            }
            Kind::GlobalVariableOnceToken | Kind::GlobalVariableOnceFunction => {
                self.arm_c116(node, kind, depth, as_prefix_context)?
            }
            Kind::GlobalVariableOnceDeclList => {
                self.arm_c117(node, kind, depth, as_prefix_context)?
            }
            Kind::PredefinedObjCAsyncCompletionHandlerImpl
            | Kind::ObjCAsyncCompletionHandlerImpl => {
                self.arm_c118(node, kind, depth, as_prefix_context)?
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn print_chunk_c8(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        let r = match kind {
            Kind::AsyncFunctionPointer => {
                self.w("async function pointer to ")?;
                done
            }
            Kind::AsyncAwaitResumePartialFunction | Kind::AsyncSuspendResumePartialFunction => {
                self.arm_c119(node, kind, depth, as_prefix_context)?
            }
            Kind::ExtendedExistentialTypeShape => {
                self.arm_c120(node, kind, depth, as_prefix_context)?
            }
            Kind::SymbolicExtendedExistentialType => {
                self.arm_c121(node, kind, depth, as_prefix_context)?
            }
            Kind::HasSymbolQuery => {
                self.w("#_hasSymbol query for ")?;
                done
            }
            _ => return Err(Stop::Unsupported),
        };
        Ok(r)
    }

    #[allow(unused_variables)]
    fn arm_a1(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("outlined bridged method (")?;
            let text = self.text(node)?;
            self.w(text)?;
            self.w(") of ")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a2(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("outlined variable #")?;
            let index = self.index(node)?;
            self.wnum(index)?;
            self.w(" of ")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a3(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("outlined read-only object #")?;
            let index = self.index(node)?;
            self.wnum(index)?;
            self.w(" of ")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a4(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let text = match self.index(node)? {
                0 => "direct",
                1 => "indirect",
                _ => return Err(Stop::Malformed),
            };
            self.w(text)?;
            self.w(" ")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a5(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.opts.qualify_entities && self.opts.display_extension_contexts {
                self.pc(node, 1, depth)?;
                self.w(".(unknown context at ")?;
                self.pc(node, 0, depth)?;
                self.w(")")?;
                if self.num_children(node)? >= 3 {
                    let third = self.child_req(node, 2)?;
                    if self.num_children(third)? > 0 {
                        self.w("<")?;
                        self.pc(node, 2, depth)?;
                        self.w(">")?;
                    }
                }
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a6(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let n = self.num_children(node)?;
            if n != 2 && n != 3 {
                return Err(Stop::Malformed);
            }
            if self.opts.qualify_entities && self.opts.display_extension_contexts {
                self.w("(extension in ")?;
                let first = self.child(node, 0)?;
                self.print(first, inc(depth), true)?;
                self.w("):")?;
            }
            self.pc(node, 1, depth)?;
            if n == 3 && !self.opts.print_for_type_name {
                self.pc(node, 2, depth)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a7(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::FunctionStyle,
            true,
            "",
            -1,
            "",
        )
    }

    #[allow(unused_variables)]
    fn arm_a8(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::FunctionStyle,
            false,
            "",
            -1,
            "subscript",
        )
    }

    #[allow(unused_variables)]
    fn arm_a9(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let type_printing = if self.num_children(node)? == 3 {
                TypePrinting::WithColon
            } else {
                TypePrinting::FunctionStyle
            };
            self.print_entity(
                node,
                depth,
                as_prefix_context,
                type_printing,
                true,
                "",
                -1,
                "",
            )?
        })
    }

    #[allow(unused_variables)]
    fn arm_a10(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let idx = self.child_req(node, 2)?;
            let extra_index = self.index(idx)? as i64 as i32;
            self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                true,
                "freestanding macro expansion #",
                extra_index.wrapping_add(1),
                "",
            )?
        })
    }

    #[allow(unused_variables)]
    fn arm_a11(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let n = self.num_children(node)?;
            if n > 0 {
                self.w("module ")?;
                self.pc(node, 0, depth)?;
            }
            if n > 1 {
                self.w(" file ")?;
                self.pc(node, 1, depth)?;
            }
            if n > 2 {
                self.w(" line ")?;
                self.pc(node, 2, depth)?;
            }
            if n > 3 {
                self.w(" column ")?;
                self.pc(node, 3, depth)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a12(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let idx = self.child_req(node, 2)?;
            let extra_index = self.index(idx)? as i64 as i32;
            self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                true,
                "unique name #",
                extra_index.wrapping_add(1),
                "",
            )?
        })
    }

    #[allow(unused_variables)]
    fn arm_a13(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::NoType,
            true,
            "",
            -1,
            "",
        )
    }

    #[allow(unused_variables)]
    fn arm_a14(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let type_printing = if self.opts.show_function_argument_types {
                TypePrinting::FunctionStyle
            } else {
                TypePrinting::NoType
            };
            let idx = self.child_req(node, 1)?;
            let extra_index = self.index(idx)? as i64 as i32;
            let name = if kind == Kind::ExplicitClosure {
                "closure #"
            } else {
                "implicit closure #"
            };
            self.print_entity(
                node,
                depth,
                as_prefix_context,
                type_printing,
                false,
                name,
                extra_index.wrapping_add(1),
                "",
            )?
        })
    }

    #[allow(unused_variables)]
    fn arm_a15(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.opts.display_unmangled_suffix {
                self.w(" with unmangled suffix ")?;
                let text = self.text(node)?;
                let quoted = quoted_string(text);
                self.w(&quoted)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a16(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::NoType,
            false,
            "variable initialization expression",
            -1,
            "",
        )
    }

    #[allow(unused_variables)]
    fn arm_a17(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::NoType,
            false,
            "property wrapper backing initializer",
            -1,
            "",
        )
    }

    #[allow(unused_variables)]
    fn arm_a18(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::NoType,
            false,
            "property wrapper init from projected value",
            -1,
            "",
        )
    }

    #[allow(unused_variables)]
    fn arm_a19(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let idx = self.child_req(node, 1)?;
            let extra_index = self.index(idx)? as i64 as i32;
            self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                false,
                "default argument ",
                extra_index,
                "",
            )?
        })
    }

    #[allow(unused_variables)]
    fn arm_a20(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let first = self.child_req(node, 0)?;
            if self.kind(first)? == Kind::LabelList {
                let second = self.child_req(node, 1)?;
                let function = self.child_req(second, 0)?;
                self.print_function_type(Some(first), function, depth)?;
            } else {
                self.pc(node, 0, depth)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a21(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::NoType,
            true,
            "",
            -1,
            "",
        )
    }

    #[allow(unused_variables)]
    fn arm_a22(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 1, depth)?;
            if self.opts.display_local_name_contexts {
                self.w(" #")?;
                let first = self.child_req(node, 0)?;
                let index = self.index(first)?;
                self.wnum(index.wrapping_add(1))?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a23(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.num_children(node)? > 1 {
                if self.opts.show_private_discriminators {
                    self.w("(")?;
                }
                self.pc(node, 1, depth)?;
                if self.opts.show_private_discriminators {
                    self.w(" in ")?;
                    let first = self.child_req(node, 0)?;
                    let text = self.text(first)?;
                    self.w(text)?;
                    self.w(")")?;
                }
            } else if self.opts.show_private_discriminators {
                self.w("(in ")?;
                let first = self.child_req(node, 0)?;
                let text = self.text(first)?;
                self.w(text)?;
                self.w(")")?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a24(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("related decl '")?;
            let first = self.child_req(node, 0)?;
            let text = self.text(first)?;
            self.w(text)?;
            self.w("' for ")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a25(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.opts.display_module_names {
                let text = self.text(node)?;
                self.w(text)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a26(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.print_function_type(None, node, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a27(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("(")?;
            self.print_children(Some(node), depth, Some(", "))?;
            self.w(")")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a28(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if let Some(label) = self.get_child_if(node, Kind::TupleElementName)? {
                let text = self.text(label)?;
                self.w(text)?;
                self.w(": ")?;
            }
            let ty = self.get_child_if(node, Kind::Type)?;
            if ty.is_none() {
                return Err(Stop::Malformed);
            }
            self.p(ty, depth)?;
            if self.get_child_if(node, Kind::VariadicMarker)?.is_some() {
                self.w("...")?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a29(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let text = self.text(node)?;
            self.w(text)?;
            self.w(": ")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a30(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("Pack{")?;
            self.print_children(Some(node), depth, Some(", "))?;
            self.w("}")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a31(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w(if kind == Kind::SILPackDirect {
                "@direct"
            } else {
                "@indirect"
            })?;
            self.w(" Pack{")?;
            self.print_children(Some(node), depth, Some(", "))?;
            self.w("}")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a32(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("/* level: ")?;
            let second = self.child_req(node, 1)?;
            let index = self.index(second)?;
            self.wnum(index)?;
            self.w(" */ ")?;
            self.w("each ")?;
            self.pc(node, 0, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a33(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        Err(Stop::Malformed)
    }

    #[allow(unused_variables)]
    fn arm_a34(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.num_children(node)? == 0 {
                let text = self.text(node)?;
                self.w(text)?;
            } else {
                self.print_children(Some(node), depth, None)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a35(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.num_children(node)? != 2 {
                return Ok(done);
            }
            self.w("retroactive @ ")?;
            self.pc(node, 0, depth)?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a36(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("lifetime dependence: ")?;
            let first = self.child_req(node, 0)?;
            match self.index(first)? {
                0x69 => self.w("inherit ")?,
                0x73 => self.w("scope ")?,
                _ => {}
            }
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a37(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("(self lifetime dependence: ")?;
            match self.index(node)? {
                0x69 => self.w("inherit) ")?,
                0x73 => self.w("scope) ")?,
                _ => {}
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a38(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.print_specialization_prefix(
                node,
                "generic partial specialization",
                depth,
                "Signature = ",
            )?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a39(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.print_specialization_prefix(
                node,
                "generic not-reabstracted partial specialization",
                depth,
                "Signature = ",
            )?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a40(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.print_specialization_prefix(
                node,
                "generic not re-abstracted specialization",
                depth,
                "",
            )?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a41(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            let e = self.num_children(node)?;
            let mut i = 1usize;
            while i < e {
                self.meter.tick()?;
                self.w(if i == 1 { " with " } else { " and " })?;
                self.pc(node, i, depth)?;
                i = inc_usize(i);
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a42(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        Err(Stop::Malformed)
    }

    #[allow(unused_variables)]
    fn arm_a43(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let text = self.text(node)?;
            let demangled = self.demangle_symbol_as_string(text)?;
            if demangled.is_empty() {
                self.w(text)?;
            } else {
                self.w(&demangled)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a44(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let text = self.text(node)?;
            self.w(text)?;
            self.w(match kind {
                Kind::InfixOperator => " infix",
                Kind::PrefixOperator => " prefix",
                _ => " postfix",
            })?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a45(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("lazy protocol witness table accessor for type ")?;
            self.pc(node, 0, depth)?;
            self.w(" and conformance ")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a46(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("lazy protocol witness table cache variable for type ")?;
            self.pc(node, 0, depth)?;
            self.w(" and conformance ")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a47(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("vtable thunk for ")?;
            self.pc(node, 1, depth)?;
            self.w(" dispatching to ")?;
            self.pc(node, 0, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a48(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("protocol witness for ")?;
            self.pc(node, 1, depth)?;
            self.w(" in conformance ")?;
            self.pc(node, 0, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a49(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.opts.shorten_partial_apply {
                self.w("partial apply")?;
            } else if kind == Kind::PartialApplyForwarder {
                self.w("partial apply forwarder")?;
            } else {
                self.w("partial apply ObjC forwarder")?;
            }
            if self.tree.has_children(node)? {
                self.w(" for ")?;
                self.print_children(Some(node), depth, None)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a50(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w(if kind == Kind::KeyPathGetterThunkHelper {
                "key path getter for "
            } else {
                "key path setter for "
            })?;
            self.pc(node, 0, depth)?;
            self.w(" : ")?;
            let n = self.num_children(node)?;
            let mut index = 1usize;
            while index < n {
                self.meter.tick()?;
                let child = self.child_req(node, index)?;
                if self.kind(child)? == Kind::IsSerialized {
                    self.w(", ")?;
                }
                self.p(Some(child), depth)?;
                index = inc_usize(index);
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_a51(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("key path index ")?;
            self.w(if kind == Kind::KeyPathEqualsThunkHelper {
                "equality"
            } else {
                "hash"
            })?;
            self.w(" operator for ")?;
            let mut last_child_index = self.num_children(node)?;
            let mut last_child = self.child_req(
                node,
                last_child_index.checked_sub(1).ok_or(Stop::Malformed)?,
            )?;
            if self.kind(last_child)? == Kind::IsSerialized {
                last_child_index = last_child_index.saturating_sub(1);
                last_child = self.child_req(
                    node,
                    last_child_index.checked_sub(1).ok_or(Stop::Malformed)?,
                )?;
            }
            if self.kind(last_child)? == Kind::DependentGenericSignature {
                self.p(Some(last_child), depth)?;
                last_child_index = last_child_index.saturating_sub(1);
            }
            self.w("(")?;
            let mut i = 0usize;
            while i < last_child_index {
                self.meter.tick()?;
                if i != 0 {
                    self.w(", ")?;
                }
                self.pc(node, i, depth)?;
                i = inc_usize(i);
            }
            self.w(")")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b52(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w("field offset for ")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b53(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.opts.shorten_thunk {
                self.w("thunk for ")?;
                let last = self.last_child(node)?;
                self.p(last, depth)?;
                return Ok(done);
            }
            self.w("reabstraction thunk ")?;
            if kind == Kind::ReabstractionThunkHelper {
                self.w("helper ")?;
            }
            let mut idx = 0usize;
            if self.num_children(node)? == 3 {
                idx = 1;
                self.pc(node, 0, depth)?;
                self.w(" ")?;
            }
            self.w("from ")?;
            self.pc(node, idx.saturating_add(1), depth)?;
            self.w(" to ")?;
            self.pc(node, idx, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b54(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w(" with global actor constraint ")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b55(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("reabstraction thunk ")?;
            let mut idx = 0usize;
            if self.num_children(node)? == 4 {
                idx = 1;
                self.pc(node, 0, depth)?;
                self.w(" ")?;
            }
            self.w("from ")?;
            self.pc(node, idx.saturating_add(2), depth)?;
            self.w(" to ")?;
            self.pc(node, idx.saturating_add(1), depth)?;
            self.w(" self ")?;
            self.pc(node, idx, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b56(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let n = self.num_children(node)?;
            let mut prefix_end_index = 0usize;
            while prefix_end_index != n {
                self.meter.tick()?;
                let c = self.child_req(node, prefix_end_index)?;
                if self.kind(c)? == Kind::AutoDiffFunctionKind {
                    break;
                }
                prefix_end_index = inc_usize(prefix_end_index);
            }
            let func_kind = self.child(node, prefix_end_index)?;
            let param_indices = self.child(node, inc_usize(prefix_end_index))?;
            let result_indices = self.child(node, inc_usize(inc_usize(prefix_end_index)))?;
            if kind == Kind::AutoDiffDerivativeVTableThunk {
                self.w("vtable thunk for ")?;
            }
            self.p(func_kind, depth)?;
            self.w(" of ")?;
            let mut optional_gen_sig: N = None;
            let mut i = 0usize;
            while i < prefix_end_index {
                self.meter.tick()?;
                let c = self.child_req(node, i)?;
                if inc_usize(i) == prefix_end_index
                    && self.kind(c)? == Kind::DependentGenericSignature
                {
                    optional_gen_sig = Some(c);
                    break;
                }
                self.p(Some(c), depth)?;
                i = inc_usize(i);
            }
            if self.opts.shorten_thunk {
                return Ok(done);
            }
            self.w(" with respect to parameters ")?;
            self.p(param_indices, depth)?;
            self.w(" and results ")?;
            self.p(result_indices, depth)?;
            if optional_gen_sig.is_some() && self.opts.display_where_clauses {
                self.w(" with ")?;
                self.p(optional_gen_sig, depth)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b57(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("autodiff self-reordering reabstraction thunk ")?;
            let from_type = self.at(node, 0)?;
            let to_type = self.at(node, 1)?;
            if self.opts.shorten_thunk {
                self.w("for ")?;
                self.p(Some(from_type), depth)?;
                return Ok(done);
            }
            let mut cursor = 2usize;
            let third = self.at(node, cursor)?;
            let optional_gen_sig = if self.kind(third)? == Kind::DependentGenericSignature {
                cursor = inc_usize(cursor);
                Some(third)
            } else {
                None
            };
            self.w("for ")?;
            let kind_node = self.at(node, cursor)?;
            self.p(Some(kind_node), depth)?;
            if optional_gen_sig.is_some() {
                self.p(optional_gen_sig, depth)?;
                self.w(" ")?;
            }
            self.w(" from ")?;
            self.p(Some(from_type), depth)?;
            self.w(" to ")?;
            self.p(Some(to_type), depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b58(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("autodiff subset parameters thunk for ")?;
            let n = self.num_children(node)?;
            // The Swift code decrements an unsigned index that wraps when there
            // are fewer than five children: no reading for those.
            if n < 5 {
                return Err(Stop::Malformed);
            }
            let mut current_index = n.saturating_sub(1);
            let to_param_indices = self.child(node, current_index)?;
            current_index = current_index.saturating_sub(1);
            let result_indices = self.child(node, current_index)?;
            current_index = current_index.saturating_sub(1);
            let param_indices = self.child(node, current_index)?;
            current_index = current_index.saturating_sub(1);
            let kind_node = self.child(node, current_index)?;
            current_index = current_index.saturating_sub(1);
            self.p(kind_node, depth)?;
            self.w(" from ")?;
            if current_index == 0 {
                let first = self.child(node, 0)?;
                self.p(first, depth)?;
            } else {
                let mut i = 0usize;
                while i < current_index {
                    self.meter.tick()?;
                    self.pc(node, i, depth)?;
                    i = inc_usize(i);
                }
            }
            if self.opts.shorten_thunk {
                return Ok(done);
            }
            self.w(" with respect to parameters ")?;
            self.p(param_indices, depth)?;
            self.w(" and results ")?;
            self.p(result_indices, depth)?;
            self.w(" to parameters ")?;
            self.p(to_param_indices, depth)?;
            if current_index > 0 {
                self.w(" of type ")?;
                self.pc(node, current_index, depth)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b59(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            match self.index(node)? & 0xFF {
                0x66 => self.w("forward-mode derivative")?,
                0x72 => self.w("reverse-mode derivative")?,
                0x64 => self.w("differential")?,
                0x70 => self.w("pullback")?,
                _ => {}
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b60(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let n = self.num_children(node)?;
            let last = self.last_child(node)?.ok_or(Stop::Malformed)?;
            let back = if self.kind(last)? == Kind::DependentGenericSignature {
                4
            } else {
                3
            };
            let kind_node_index = n.checked_sub(back).ok_or(Stop::Malformed)?;
            let kind_node = self.child_req(node, kind_node_index)?;
            let raw = self.index(kind_node)?;
            self.differentiability_kind(raw)?;
            self.w(" differentiability witness for ")?;
            let mut idx = 0usize;
            while idx < n {
                self.meter.tick()?;
                let c = self.child_req(node, idx)?;
                if self.kind(c)? == Kind::Index {
                    break;
                }
                self.p(Some(c), depth)?;
                idx = inc_usize(idx);
            }
            idx = inc_usize(idx);
            self.w(" with respect to parameters ")?;
            self.pc(node, idx, depth)?;
            idx = inc_usize(idx);
            self.w(" and results ")?;
            self.pc(node, idx, depth)?;
            idx = inc_usize(idx);
            if idx < n {
                let gen_sig = self.child_req(node, idx)?;
                if self.kind(gen_sig)? != Kind::DependentGenericSignature {
                    return Err(Stop::Malformed);
                }
                self.w(" with ")?;
                self.p(Some(gen_sig), depth)?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b61(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("{")?;
            let text = self.text(node)?;
            let mut printed_any_index = false;
            for (i, c) in text.bytes().enumerate() {
                self.meter.tick()?;
                if c != b'S' {
                    if c != b'U' {
                        return Err(Stop::Malformed);
                    }
                    continue;
                }
                if printed_any_index {
                    self.w(", ")?;
                }
                self.wnum(u64::try_from(i).unwrap_or(u64::MAX))?;
                printed_any_index = true;
            }
            self.w("}")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b62(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w(if kind == Kind::AssociatedConformanceDescriptor {
                "associated conformance descriptor for "
            } else {
                "default associated conformance accessor for "
            })?;
            self.pc(node, 0, depth)?;
            self.w(".")?;
            self.pc(node, 1, depth)?;
            self.w(": ")?;
            self.pc(node, 2, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b63(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("associated type metadata accessor for ")?;
            self.pc(node, 1, depth)?;
            self.w(" in ")?;
            self.pc(node, 0, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b64(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("base conformance descriptor for ")?;
            self.pc(node, 0, depth)?;
            self.w(": ")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b65(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("associated type witness table accessor for ")?;
            self.pc(node, 1, depth)?;
            self.w(" : ")?;
            self.pc(node, 2, depth)?;
            self.w(" in ")?;
            self.pc(node, 0, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b66(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("base witness table accessor for ")?;
            self.pc(node, 1, depth)?;
            self.w(" in ")?;
            self.pc(node, 0, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b67(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let first = self.child_req(node, 0)?;
            let index = self.index(first)?;
            let name = value_witness_name(index)?;
            self.w(name)?;
            if self.opts.shorten_value_witness {
                self.w(" for ")?;
            } else {
                self.w(" value witness for ")?;
            }
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b68(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.print_bound_generic(node, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b69(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let mut idx = 0usize;
            if self.num_children(node)? == 2 {
                self.pc(node, idx, depth)?;
                self.w(" ")?;
                idx = 1;
            }
            let wrapper = self.child_req(node, idx)?;
            let ty = self.child_req(wrapper, 0)?;
            self.print_with_parens(ty, depth)?;
            if is_existential_type(self.kind(ty)?) {
                self.w(".Protocol")?;
            } else {
                self.w(".Type")?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b70(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("any ")?;
            self.pc(node, 0, depth)?;
            self.w("<")?;
            self.pc(node, 1, depth)?;
            self.w(">")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b71(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let mut idx = 0usize;
            if self.num_children(node)? == 2 {
                self.pc(node, idx, depth)?;
                self.w(" ")?;
                idx = 1;
            }
            self.pc(node, idx, depth)?;
            self.w(".Type")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b72(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w(".")?;
            let second = self.child_req(node, 1)?;
            let text = self.text(second)?;
            self.w(text)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b73(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let Some(type_list) = self.child(node, 0)? else {
                return Ok(done);
            };
            if self.num_children(type_list)? == 0 {
                self.w("Any")?;
            } else {
                self.print_children(Some(type_list), depth, Some(" & "))?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b74(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.num_children(node)? < 2 {
                return Ok(done);
            }
            let protocols = self.child_req(node, 0)?;
            self.pc(node, 1, depth)?;
            self.w(" & ")?;
            if self.num_children(protocols)? < 1 {
                return Ok(done);
            }
            let type_list = self.child_req(protocols, 0)?;
            self.print_children(Some(type_list), depth, Some(" & "))?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_b75(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.num_children(node)? < 1 {
                return Ok(done);
            }
            let protocols = self.child_req(node, 0)?;
            if self.num_children(protocols)? < 1 {
                return Ok(done);
            }
            let type_list = self.child_req(protocols, 0)?;
            if self.num_children(type_list)? > 0 {
                self.print_children(Some(type_list), depth, Some(" & "))?;
                self.w(" & ")?;
            }
            if self.opts.qualify_entities && self.opts.display_stdlib_module {
                self.w("Swift.")?;
            }
            self.w("AnyObject")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c76(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let first = self.child(node, 0)?;
            let name = if self.is_class_type(first)? {
                "__allocating_init"
            } else {
                "init"
            };
            self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::FunctionStyle,
                false,
                name,
                -1,
                "",
            )?
        })
    }

    #[allow(unused_variables)]
    fn arm_c77(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let has_name = self.num_children(node)? > 2;
            self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::FunctionStyle,
                has_name,
                "init",
                -1,
                "",
            )?
        })
    }

    #[allow(unused_variables)]
    fn arm_c78(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::NoType,
            false,
            "deinit",
            -1,
            "",
        )
    }

    #[allow(unused_variables)]
    fn arm_c79(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let first = self.child(node, 0)?;
            let name = if self.is_class_type(first)? {
                "__deallocating_deinit"
            } else {
                "deinit"
            };
            self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                false,
                name,
                -1,
                "",
            )?
        })
    }

    #[allow(unused_variables)]
    fn arm_c80(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::NoType,
            false,
            "__ivar_initializer",
            -1,
            "",
        )
    }

    #[allow(unused_variables)]
    fn arm_c81(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        self.print_entity(
            node,
            depth,
            as_prefix_context,
            TypePrinting::NoType,
            false,
            "__ivar_destroyer",
            -1,
            "",
        )
    }

    #[allow(unused_variables)]
    fn arm_c82(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.num_children(node)? == 4 {
                self.w("property behavior storage of ")?;
                self.pc(node, 2, depth)?;
                self.w(" in ")?;
                self.pc(node, 0, depth)?;
                self.w(" : ")?;
                self.pc(node, 1, depth)?;
            } else {
                self.pc(node, 0, depth)?;
                if self.opts.display_protocol_conformances {
                    self.w(" : ")?;
                    self.pc(node, 1, depth)?;
                    self.w(" in ")?;
                    self.pc(node, 2, depth)?;
                }
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c83(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("@differentiable")?;
            match self.index(node)? & 0xFF {
                0x64 => {}
                0x6C => self.w("(_linear)")?,
                0x66 => self.w("(_forward)")?,
                0x72 => self.w("(reverse)")?,
                0 => return Err(Stop::Malformed),
                _ => {}
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c84(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let text = self.text(node)?;
            if !text.is_empty() {
                self.w(text)?;
                self.w(" ")?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c85(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("@convention(")?;
            match self.num_children(node)? {
                1 => {
                    let first = self.child_req(node, 0)?;
                    let text = self.text(first)?;
                    self.w(text)?;
                }
                2 => {
                    let first = self.child_req(node, 0)?;
                    let text = self.text(first)?;
                    self.w(text)?;
                    self.w(", mangledCType: \"")?;
                    self.pc(node, 1, depth)?;
                    self.w("\"")?;
                }
                _ => return Err(Stop::Malformed),
            }
            self.w(")")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c86(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        Err(Stop::Malformed)
    }

    #[allow(unused_variables)]
    fn arm_c87(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w(" ")?;
            let n = self.num_children(node)?;
            if n == 3 {
                self.pc(node, 1, depth)?;
            }
            if n == 4 {
                self.pc(node, 1, depth)?;
                self.pc(node, 2, depth)?;
            }
            let last = self.last_child(node)?;
            self.p(last, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c88(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("for <")?;
            let first = self.child_req(node, 0)?;
            self.print_children(Some(first), depth, Some(", "))?;
            self.w(">")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c89(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("@substituted ")?;
            self.pc(node, 0, depth)?;
            self.w(" for <")?;
            let second = self.child_req(node, 1)?;
            self.print_children(Some(second), depth, Some(", "))?;
            self.w(">")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c90(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        Err(Stop::Malformed)
    }

    #[allow(unused_variables)]
    fn arm_c91(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w(": ")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c92(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w(": ~")?;
            let second = self.child_req(node, 1)?;
            match self.index(second)? {
                0 => self.w("Swift.Copyable")?,
                1 => self.w("Swift.Escapable")?,
                bit => {
                    self.w("Swift.<bit ")?;
                    self.wnum(bit)?;
                    self.w(">")?;
                }
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c93(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w(": ")?;
            let layout = self.child_req(node, 1)?;
            if self.kind(layout)? != Kind::Identifier {
                return Err(Stop::Malformed);
            }
            let text = self.text(layout)?;
            let bytes = text.as_bytes();
            if bytes.len() != 1 {
                return Err(Stop::Malformed);
            }
            let name = match bytes.first().copied().unwrap_or(0) {
                b'U' => "_UnknownLayout",
                b'R' => "_RefCountedObject",
                b'N' => "_NativeRefCountedObject",
                b'C' => "AnyObject",
                b'D' => "_NativeClass",
                b'T' | b'E' | b'e' => "_Trivial",
                b'M' | b'm' => "_TrivialAtMost",
                _ => "",
            };
            self.w(name)?;
            if self.num_children(node)? > 2 {
                self.w("(")?;
                self.pc(node, 2, depth)?;
                if self.num_children(node)? > 3 {
                    self.w(", ")?;
                    self.pc(node, 3, depth)?;
                }
                self.w(")")?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c94(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w(" == ")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c95(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w(".shape == ")?;
            self.pc(node, 1, depth)?;
            self.w(".shape")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c96(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let first = self.child_req(node, 0)?;
            let second = self.child_req(node, 1)?;
            let param_depth = low32(self.index(first)?);
            let index = low32(self.index(second)?);
            let name = generic_parameter_name(param_depth, index);
            self.w(&name)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c97(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let sig = self.child(node, 0)?;
            let dep_ty = self.child_req(node, 1)?;
            self.p(sig, depth)?;
            if self.need_space_before_type(dep_ty)? {
                self.w(" ")?;
            }
            self.p(Some(dep_ty), depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c98(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w(".")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c99(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.num_children(node)? > 1 {
                self.pc(node, 1, depth)?;
                self.w(".")?;
            }
            self.pc(node, 0, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c100(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("@differentiable")?;
            match self.index(node)? & 0xFF {
                0x66 => self.w("(_forward)")?,
                0x72 => self.w("(reverse)")?,
                0x6C => self.w("(_linear)")?,
                0x64 => {}
                0 => return Err(Stop::Malformed),
                _ => {}
            }
            self.w(" ")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c101(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.num_children(node)? > 0 {
                self.w("@")?;
                self.pc(node, 0, depth)?;
                self.w(" ")?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c102(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w(" throws(")?;
            if self.num_children(node)? == 1 {
                self.pc(node, 0, depth)?;
            }
            self.w(")")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c103(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let n = self.num_children(node)?;
            if n != 1 && n != 3 {
                return Err(Stop::Malformed);
            }
            let layout = self.child_req(node, 0)?;
            if self.kind(layout)? != Kind::SILBoxLayout {
                return Err(Stop::Malformed);
            }
            let mut generic_args: N = None;
            if n == 3 {
                let signature = self.child_req(node, 1)?;
                if self.kind(signature)? != Kind::DependentGenericSignature {
                    return Err(Stop::Malformed);
                }
                let args = self.child_req(node, 2)?;
                if self.kind(args)? != Kind::TypeList {
                    return Err(Stop::Malformed);
                }
                generic_args = Some(args);
                self.p(Some(signature), depth)?;
                self.w(" ")?;
            }
            self.p(Some(layout), depth)?;
            if let Some(args) = generic_args {
                self.w(" <")?;
                let e = self.num_children(args)?;
                let mut i = 0usize;
                while i < e {
                    self.meter.tick()?;
                    if i > 0 {
                        self.w(", ")?;
                    }
                    self.pc(args, i, depth)?;
                    i = inc_usize(i);
                }
                self.w(">")?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c104(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("{")?;
            let n = self.num_children(node)?;
            let mut i = 0usize;
            while i < n {
                self.meter.tick()?;
                if i > 0 {
                    self.w(",")?;
                }
                self.w(" ")?;
                self.pc(node, i, depth)?;
                i = inc_usize(i);
            }
            self.w(" }")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c105(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w(if kind == Kind::SILBoxImmutableField {
                "let "
            } else {
                "var "
            })?;
            if self.num_children(node)? != 1 {
                return Err(Stop::Malformed);
            }
            let first = self.child_req(node, 0)?;
            if self.kind(first)? != Kind::Type {
                return Err(Stop::Malformed);
            }
            self.p(Some(first), depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c106(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let n = self.num_children(node)?;
            if n > 0 {
                self.w("(")?;
                let mut i = 0usize;
                while i < n {
                    self.meter.tick()?;
                    if i > 0 {
                        self.w(", ")?;
                    }
                    self.pc(node, i, depth)?;
                    i = inc_usize(i);
                }
                self.w(")")?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c107(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("concrete protocol conformance ")?;
            if self.tree.has_index(node)? {
                self.w("#")?;
                let index = self.index(node)?;
                self.wnum(index)?;
                self.w(" ")?;
            }
            self.pc(node, 0, depth)?;
            self.w(" to ")?;
            self.pc(node, 1, depth)?;
            if self.num_children(node)? > 2 {
                let third = self.child_req(node, 2)?;
                if self.num_children(third)? > 0 {
                    self.w(" with conditional requirements: ")?;
                    self.pc(node, 2, depth)?;
                }
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c108(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w(match kind {
                Kind::DependentProtocolConformanceAssociated => {
                    "dependent associated protocol conformance "
                }
                Kind::DependentProtocolConformanceInherited => {
                    "dependent inherited protocol conformance "
                }
                _ => "dependent root protocol conformance ",
            })?;
            let third = self.child(node, 2)?;
            self.print_optional_index(third.ok_or(Stop::Malformed)?)?;
            self.pc(node, 0, depth)?;
            self.w(" to ")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c109(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let first = self.child_req(node, 0)?;
            self.print_with_parens(first, depth)?;
            self.w("?")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c110(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("[")?;
            self.pc(node, 0, depth)?;
            self.w("]")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c111(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("[")?;
            self.pc(node, 0, depth)?;
            self.w(" : ")?;
            self.pc(node, 1, depth)?;
            self.w("]")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c112(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("(")?;
            self.pc(node, 0, depth)?;
            self.w(")")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c113(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("<<opaque return type of ")?;
            self.print_children(Some(node), depth, None)?;
            self.w(">>")?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c114(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.pc(node, 0, depth)?;
            self.w(".")?;
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c115(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w("accessor function at ")?;
            let index = self.index(node)?;
            self.wnum(index)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c116(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            self.w(if kind == Kind::GlobalVariableOnceToken {
                "one-time initialization token for "
            } else {
                "one-time initialization function for "
            })?;
            if self.opts.qualify_entities {
                let context = self.child_req(node, 0)?;
                self.print_context(context)?;
            }
            self.pc(node, 1, depth)?;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c117(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let n = self.num_children(node)?;
            if n == 1 {
                self.pc(node, 0, depth)?;
            } else {
                self.w("(")?;
                let mut i = 0usize;
                while i < n {
                    self.meter.tick()?;
                    if i != 0 {
                        self.w(", ")?;
                    }
                    self.pc(node, i, depth)?;
                    i = inc_usize(i);
                }
                self.w(")")?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c118(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if kind == Kind::PredefinedObjCAsyncCompletionHandlerImpl {
                self.w("predefined ")?;
            }
            self.w("@objc completion handler block implementation for ")?;
            if self.num_children(node)? >= 4 {
                self.pc(node, 3, depth)?;
            }
            self.pc(node, 0, depth)?;
            self.w(" with result type ")?;
            self.pc(node, 1, depth)?;
            let flag = self.child_req(node, 2)?;
            match self.index(flag)? {
                0 => {}
                1 => self.w(" nonzero on error")?,
                2 => self.w(" zero on error")?,
                _ => self.w(" <invalid error flag>")?,
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c119(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            if self.opts.show_async_resume_partial {
                self.w("(")?;
                self.pc(node, 0, depth)?;
                self.w(")")?;
                self.w(if kind == Kind::AsyncAwaitResumePartialFunction {
                    " await resume partial function for "
                } else {
                    " suspend resume partial function for "
                })?;
            }
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c120(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let saved = self.opts.display_where_clauses;
            self.opts.display_where_clauses = true;
            let (gen_sig, ty) = if self.num_children(node)? == 2 {
                (self.child(node, 1)?, self.child(node, 2)?)
            } else {
                (None, self.child(node, 1)?)
            };
            self.w("existential shape for ")?;
            if gen_sig.is_some() {
                self.p(gen_sig, depth)?;
                self.w(" ")?;
            }
            self.w("any ")?;
            self.p(ty, depth)?;
            self.opts.display_where_clauses = saved;
            done
        })
    }

    #[allow(unused_variables)]
    fn arm_c121(&mut self, node: Id, kind: Kind, depth: u32, as_prefix_context: bool) -> R {
        let done: N = None;
        Ok({
            let shape = self.child_req(node, 0)?;
            let is_unique =
                self.kind(shape)? == Kind::UniqueExtendedExistentialTypeShapeSymbolicReference;
            self.w("symbolic existential type (")?;
            self.w(if is_unique { "" } else { "non-" })?;
            self.w("unique) 0x")?;
            let index = self.index(shape)?;
            self.write_hex(index)?;
            self.w(" <")?;
            self.pc(node, 1, depth)?;
            if self.num_children(node)? > 2 {
                self.w(", ")?;
                self.pc(node, 2, depth)?;
            }
            self.w(">")?;
            done
        })
    }
}

/// Which chunk of `print_cases` holds the case for a node kind.
fn chunk_index(kind: Kind) -> usize {
    match kind {
        Kind::Static => 0,
        Kind::AsyncRemoved => 0,
        Kind::CurryThunk => 0,
        Kind::DispatchThunk => 0,
        Kind::MethodDescriptor => 0,
        Kind::MethodLookupFunction => 0,
        Kind::ObjCMetadataUpdateFunction => 0,
        Kind::ObjCResilientClassStub => 0,
        Kind::FullObjCResilientClassStub => 1,
        Kind::OutlinedBridgedMethod => 1,
        Kind::OutlinedCopy => 1,
        Kind::OutlinedConsume => 1,
        Kind::OutlinedRetain => 1,
        Kind::OutlinedRelease => 1,
        Kind::OutlinedInitializeWithTake => 1,
        Kind::OutlinedInitializeWithCopy | Kind::OutlinedInitializeWithCopyNoValueWitness => 1,
        Kind::OutlinedAssignWithTake | Kind::OutlinedAssignWithTakeNoValueWitness => 2,
        Kind::OutlinedAssignWithCopy | Kind::OutlinedAssignWithCopyNoValueWitness => 2,
        Kind::OutlinedDestroy | Kind::OutlinedDestroyNoValueWitness => 2,
        Kind::OutlinedEnumProjectDataForLoad => 2,
        Kind::OutlinedEnumTagStore => 2,
        Kind::OutlinedEnumGetTag => 2,
        Kind::OutlinedVariable => 2,
        Kind::OutlinedReadOnlyObject => 2,
        Kind::Directness => 3,
        Kind::AnonymousContext => 3,
        Kind::Extension => 3,
        Kind::Variable => 3,
        Kind::Function | Kind::BoundGenericFunction => 3,
        Kind::Subscript => 3,
        Kind::Macro => 3,
        Kind::AccessorAttachedMacroExpansion => 3,
        Kind::MemberAttributeAttachedMacroExpansion => 4,
        Kind::MemberAttachedMacroExpansion => 4,
        Kind::PeerAttachedMacroExpansion => 4,
        Kind::ConformanceAttachedMacroExpansion => 4,
        Kind::ExtensionAttachedMacroExpansion => 4,
        Kind::PreambleAttachedMacroExpansion => 4,
        Kind::BodyAttachedMacroExpansion => 4,
        Kind::FreestandingMacroExpansion => 4,
        Kind::MacroExpansionLoc => 5,
        Kind::MacroExpansionUniqueName => 5,
        Kind::GenericTypeParamDecl => 5,
        Kind::ExplicitClosure | Kind::ImplicitClosure => 5,
        Kind::Global => 5,
        Kind::Suffix => 5,
        Kind::Initializer => 5,
        Kind::PropertyWrapperBackingInitializer => 5,
        Kind::PropertyWrapperInitFromProjectedValue => 6,
        Kind::DefaultArgumentInitializer => 6,
        Kind::DeclContext | Kind::Type => 6,
        Kind::TypeMangling => 6,
        Kind::Class
        | Kind::Structure
        | Kind::Enum
        | Kind::Protocol
        | Kind::TypeAlias
        | Kind::OtherNominalType => 6,
        Kind::LocalDeclName => 6,
        Kind::PrivateDeclName => 6,
        Kind::RelatedEntityDeclName => 6,
        Kind::Module => 7,
        Kind::Identifier | Kind::ClangType | Kind::BuiltinTypeName => 7,
        Kind::Index | Kind::Number | Kind::SpecializationPassID => 7,
        Kind::UnknownIndex => 7,
        Kind::FunctionType
        | Kind::UncurriedFunctionType
        | Kind::NoEscapeFunctionType
        | Kind::AutoClosureType
        | Kind::EscapingAutoClosureType
        | Kind::ThinFunctionType
        | Kind::CFunctionPointer
        | Kind::ObjCBlock
        | Kind::EscapingObjCBlock => 7,
        Kind::ArgumentTuple => 7,
        Kind::Tuple => 7,
        Kind::TupleElement => 7,
        Kind::TupleElementName => 8,
        Kind::Pack => 8,
        Kind::SILPackDirect | Kind::SILPackIndirect => 8,
        Kind::PackExpansion => 8,
        Kind::PackElement => 8,
        Kind::PackElementLevel => 8,
        Kind::ReturnType => 8,
        Kind::RetroactiveConformance => 8,
        Kind::Weak => 9,
        Kind::Unowned => 9,
        Kind::Unmanaged => 9,
        Kind::InOut => 9,
        Kind::Isolated => 9,
        Kind::Sending => 9,
        Kind::CompileTimeConst => 9,
        Kind::Shared => 9,
        Kind::Owned => 10,
        Kind::NoDerivative => 10,
        Kind::ParamLifetimeDependence => 10,
        Kind::SelfLifetimeDependence => 10,
        Kind::NonObjCAttribute => 10,
        Kind::ObjCAttribute => 10,
        Kind::DirectMethodReferenceAttribute => 10,
        Kind::DynamicAttribute => 10,
        Kind::VTableAttribute => 11,
        Kind::FunctionSignatureSpecialization => 11,
        Kind::GenericPartialSpecialization => 11,
        Kind::GenericPartialSpecializationNotReAbstracted => 11,
        Kind::GenericSpecialization | Kind::GenericSpecializationInResilienceDomain => 11,
        Kind::GenericSpecializationPrespecialized => 11,
        Kind::GenericSpecializationNotReAbstracted => 11,
        Kind::InlinedGenericFunction => 11,
        Kind::IsSerialized => 12,
        Kind::MetatypeParamsRemoved => 12,
        Kind::GenericSpecializationParam => 12,
        Kind::FunctionSignatureSpecializationReturn
        | Kind::FunctionSignatureSpecializationParam => 12,
        Kind::FunctionSignatureSpecializationParamPayload => 12,
        Kind::FunctionSignatureSpecializationParamKind => 12,
        Kind::BuiltinTupleType => 12,
        Kind::InfixOperator | Kind::PrefixOperator | Kind::PostfixOperator => 12,
        Kind::LazyProtocolWitnessTableAccessor => 13,
        Kind::LazyProtocolWitnessTableCacheVariable => 13,
        Kind::ProtocolSelfConformanceWitnessTable => 13,
        Kind::ProtocolWitnessTableAccessor => 13,
        Kind::ProtocolWitnessTable => 13,
        Kind::ProtocolWitnessTablePattern => 13,
        Kind::GenericProtocolWitnessTable => 13,
        Kind::GenericProtocolWitnessTableInstantiationFunction => 13,
        Kind::ResilientProtocolWitnessTable => 14,
        Kind::VTableThunk => 14,
        Kind::ProtocolSelfConformanceWitness => 14,
        Kind::ProtocolWitness => 14,
        Kind::PartialApplyForwarder | Kind::PartialApplyObjCForwarder => 14,
        Kind::KeyPathGetterThunkHelper | Kind::KeyPathSetterThunkHelper => 14,
        Kind::KeyPathEqualsThunkHelper | Kind::KeyPathHashThunkHelper => 14,
        Kind::FieldOffset => 15,
        Kind::ReabstractionThunk | Kind::ReabstractionThunkHelper => 15,
        Kind::ReabstractionThunkHelperWithGlobalActor => 15,
        Kind::ReabstractionThunkHelperWithSelf => 15,
        Kind::AutoDiffFunction | Kind::AutoDiffDerivativeVTableThunk => 15,
        Kind::AutoDiffSelfReorderingReabstractionThunk => 15,
        Kind::AutoDiffSubsetParametersThunk => 15,
        Kind::AutoDiffFunctionKind => 15,
        Kind::DifferentiabilityWitness => 16,
        Kind::IndexSubset => 16,
        Kind::BackDeploymentFallback => 16,
        Kind::AssociatedConformanceDescriptor | Kind::DefaultAssociatedConformanceAccessor => 16,
        Kind::AssociatedTypeMetadataAccessor => 16,
        Kind::BaseConformanceDescriptor => 16,
        Kind::AssociatedTypeWitnessTableAccessor => 16,
        Kind::BaseWitnessTableAccessor => 16,
        Kind::ValueWitness => 17,
        Kind::BoundGenericClass
        | Kind::BoundGenericStructure
        | Kind::BoundGenericEnum
        | Kind::BoundGenericProtocol
        | Kind::BoundGenericOtherNominalType
        | Kind::BoundGenericTypeAlias => 17,
        Kind::DynamicSelf | Kind::ConstrainedExistentialSelf => 17,
        Kind::Metatype => 17,
        Kind::ConstrainedExistential => 17,
        Kind::ConstrainedExistentialRequirementList => 17,
        Kind::ExistentialMetatype => 17,
        Kind::MetatypeRepresentation => 17,
        Kind::AssociatedTypeRef => 18,
        Kind::ProtocolList => 18,
        Kind::ProtocolListWithClass => 18,
        Kind::ProtocolListWithAnyObject => 18,
        Kind::AssociatedType | Kind::OpaqueReturnTypeIndex | Kind::OpaqueReturnTypeParent => 18,
        Kind::Allocator => 19,
        Kind::Constructor => 19,
        Kind::Destructor => 19,
        Kind::Deallocator => 19,
        Kind::IVarInitializer => 19,
        Kind::IVarDestroyer => 19,
        Kind::ProtocolConformance => 19,
        Kind::TypeList => 19,
        Kind::LabelList => 20,
        Kind::ImplDifferentiabilityKind => 20,
        Kind::ImplEscaping => 20,
        Kind::ImplErasedIsolation => 20,
        Kind::ImplSendingResult => 20,
        Kind::ImplConvention | Kind::ImplFunctionAttribute => 20,
        Kind::ImplParameterResultDifferentiability | Kind::ImplParameterSending => 20,
        Kind::ImplFunctionConvention => 20,
        Kind::ImplFunctionConventionName => 21,
        Kind::ImplErrorResult => 21,
        Kind::ImplYield => 21,
        Kind::ImplParameter | Kind::ImplResult => 21,
        Kind::ImplFunctionType => 21,
        Kind::ImplInvocationSubstitutions => 21,
        Kind::ImplPatternSubstitutions => 21,
        Kind::ErrorType => 21,
        Kind::DependentPseudogenericSignature | Kind::DependentGenericSignature => 22,
        Kind::DependentGenericParamCount | Kind::DependentGenericParamPackMarker => 22,
        Kind::DependentGenericConformanceRequirement => 22,
        Kind::DependentGenericInverseConformanceRequirement => 22,
        Kind::DependentGenericLayoutRequirement => 22,
        Kind::DependentGenericSameTypeRequirement => 22,
        Kind::DependentGenericSameShapeRequirement => 22,
        Kind::DependentGenericParamType => 22,
        Kind::DependentGenericType => 23,
        Kind::DependentMemberType => 23,
        Kind::DependentAssociatedTypeRef => 23,
        Kind::ConcurrentFunctionType => 23,
        Kind::DifferentiableFunctionType => 23,
        Kind::GlobalActorFunctionType => 23,
        Kind::IsolatedAnyFunctionType => 23,
        Kind::SendingResultFunctionType => 23,
        Kind::AsyncAnnotation => 24,
        Kind::ThrowsAnnotation => 24,
        Kind::TypedThrowsAnnotation => 24,
        Kind::EmptyList => 24,
        Kind::FirstElementMarker => 24,
        Kind::VariadicMarker => 24,
        Kind::SILBoxTypeWithLayout => 24,
        Kind::SILBoxLayout => 24,
        Kind::SILBoxImmutableField | Kind::SILBoxMutableField => 25,
        Kind::AssocTypePath => 25,
        Kind::AnyProtocolConformanceList => 25,
        Kind::ConcreteProtocolConformance => 25,
        Kind::DependentProtocolConformanceAssociated
        | Kind::DependentProtocolConformanceInherited
        | Kind::DependentProtocolConformanceRoot => 25,
        Kind::SugaredOptional => 25,
        Kind::SugaredArray => 25,
        Kind::SugaredDictionary => 25,
        Kind::SugaredParen => 26,
        Kind::OpaqueReturnType => 26,
        Kind::OpaqueReturnTypeOf => 26,
        Kind::OpaqueType => 26,
        Kind::AccessorFunctionReference => 26,
        Kind::GlobalVariableOnceToken | Kind::GlobalVariableOnceFunction => 26,
        Kind::GlobalVariableOnceDeclList => 26,
        Kind::PredefinedObjCAsyncCompletionHandlerImpl | Kind::ObjCAsyncCompletionHandlerImpl => 26,
        Kind::AsyncFunctionPointer => 27,
        Kind::AsyncAwaitResumePartialFunction | Kind::AsyncSuspendResumePartialFunction => 27,
        Kind::ExtendedExistentialTypeShape => 27,
        Kind::SymbolicExtendedExistentialType => 27,
        Kind::HasSymbolQuery => 27,
        _ => usize::MAX,
    }
}

#[cfg(test)]
mod tests {
    use super::super::node::Payload;
    use super::*;
    use crate::swift_reader::DEFAULT_LIMITS;

    /// The cap is checked before the text goes in, so a long piece never sits
    /// in the buffer.
    #[test]
    fn w_refuses_text_that_would_pass_the_cap_before_it_appends() {
        let tree = Tree::default();
        let mut printer = Printer::new(&tree, Options::complete(), Meter::new(DEFAULT_LIMITS), 16);
        assert_eq!(printer.w(&"a".repeat(100_000)), Err(Stop::Output));
        assert!(printer.out.len() < 16);
    }

    /// A name nested in a node (a function specialization names a function by
    /// its mangled name) is read only if it is within the input cap.
    #[test]
    fn a_nested_name_over_the_input_cap_is_refused() {
        let tree = Tree::default();
        let mut printer =
            Printer::new(&tree, Options::complete(), Meter::new(DEFAULT_LIMITS), 4096);
        let name = format!("$s{}", "!".repeat(4200));
        assert_eq!(
            printer.demangle_symbol_as_string(&name).err(),
            Some(Stop::Output)
        );
    }

    /// A subset-parameters thunk has at least five children. With fewer the
    /// Swift code runs an index past the front: no reading.
    #[test]
    fn an_autodiff_subset_thunk_with_four_children_is_malformed() -> Result<(), Stop> {
        let mut tree = Tree::default();
        let thunk = tree.push(Kind::AutoDiffSubsetParametersThunk, Payload::None)?;
        for _ in 0..4 {
            let child = tree.push(Kind::Identifier, Payload::Text("a".to_owned()))?;
            tree.add_child(thunk, child)?;
        }
        let mut printer =
            Printer::new(&tree, Options::complete(), Meter::new(DEFAULT_LIMITS), 4096);
        assert_eq!(printer.print_root(Some(thunk)), Err(Stop::Malformed));
        Ok(())
    }

    /// Kinds that the `$s` parser never makes are not printed.
    #[test]
    fn kinds_the_parser_never_makes_are_unsupported() -> Result<(), Stop> {
        for kind in [
            Kind::DeclContext,
            Kind::VTableAttribute,
            Kind::AssociatedType,
        ] {
            let mut tree = Tree::default();
            let node = tree.push(kind, Payload::None)?;
            let child = tree.push(Kind::Identifier, Payload::Text("a".to_owned()))?;
            tree.add_child(node, child)?;
            let mut printer =
                Printer::new(&tree, Options::complete(), Meter::new(DEFAULT_LIMITS), 4096);
            assert_eq!(
                printer.print_root(Some(node)),
                Err(Stop::Unsupported),
                "{kind:?}"
            );
        }
        Ok(())
    }
}
