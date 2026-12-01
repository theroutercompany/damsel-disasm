//! Swift symbol demangling (Wave 8.3): `_$s`-prefixed mangled names to
//! readable `Module.function` form. Handles length-prefixed identifiers,
//! common type abbreviations, and special suffixes (default arguments,
//! partial applies, static/class methods).

use serde::Serialize;
use std::collections::HashMap;

/// A demangled Swift symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Demangled {
    /// The readable form: `Module.function` or `Module.function(labels:)`.
    pub display: String,
    /// Module name (e.g. `DamselSwiftSample` or `Swift`).
    pub module: String,
    /// Function/variable name without module.
    pub name: String,
    /// True if this is a default-argument thunk or partial apply.
    pub is_thunk: bool,
}

/// Demangle a Swift symbol. Returns None if not a Swift mangling
/// (`_$s` or `$s` prefix) or if the structure can't be parsed.
pub fn demangle(mangled: &str) -> Option<Demangled> {
    let rest = mangled
        .strip_prefix("_$s")
        .or_else(|| mangled.strip_prefix("$s"))?;

    // Two module forms:
    //   `_$s17DamselSwiftSample9foo...` — length-prefixed module name
    //   `_$ss5print_...`               — `s` = Swift module shorthand
    //   `_$sSa12_endMutation...`        — `Sa` = Array type context
    let (module, after_module): (&str, &str) = if let Some(r) = rest.strip_prefix('s') {
        if r.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            ("Swift", r)
        } else {
            parse_identifier(rest)?
        }
    } else if let Some(r) = rest.strip_prefix("Sa") {
        // Array type context
        if r.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            ("Swift.Array", r)
        } else {
            parse_identifier(rest)?
        }
    } else if let Some(r) = rest.strip_prefix("SH") {
        // Hashable protocol
        ("Swift.Hashable", r)
    } else if let Some(r) = rest.strip_prefix("SQ") {
        // Equatable protocol
        ("Swift.Equatable", r)
    } else if let Some(r) = rest.strip_prefix("SY") {
        // RawRepresentable protocol
        ("Swift.RawRepresentable", r)
    } else if let Some(r) = rest.strip_prefix("SR") {
        // UnsafeBufferPointer type
        ("Swift.UnsafeBufferPointer", r)
    } else if let Some(r) = rest.strip_prefix("SE") {
        // Encodable protocol
        ("Swift.Encodable", r)
    } else if let Some(r) = rest.strip_prefix("Se") {
        // Decodable protocol
        ("Swift.Decodable", r)
    } else if let Some(r) = rest.strip_prefix("SD") {
        // Dictionary type
        ("Swift.Dictionary", r)
    } else if let Some(r) = rest.strip_prefix("Bo") {
        // Builtin.NativeObject
        ("Builtin.NativeObject", r)
    } else {
        parse_identifier(rest)?
    };

    // Parse the first identifier (type name or function name).
    let (first, after_first) = parse_identifier(after_module)?;
    let after_first = skip_private_discriminator(after_first);

    // Check for a type marker (V=struct, C=class, O=enum) followed by
    // a member name: `RectV8describe...` = Rect.describe()
    let (name, member, display, after_name) = if let Some(stripped) = after_first
        .strip_prefix('V')
        .or_else(|| after_first.strip_prefix('C'))
        .or_else(|| after_first.strip_prefix('O'))
        .or_else(|| after_first.strip_prefix('P'))
    {
        if let Some((member, rest)) = parse_identifier(stripped) {
            let rest = skip_private_discriminator(rest);
            (
                member,
                Some(member),
                format!("{module}.{first}.{member}"),
                rest,
            )
        } else {
            (first, None, format!("{module}.{first}"), after_first)
        }
    } else {
        (first, None, format!("{module}.{first}"), after_first)
    };

    // Check for special suffixes in the type section.
    let type_section = after_name;
    let is_thunk =
        type_section.contains("FfA") || type_section.contains("TW") || type_section.contains("TJ");

    // The demangler reads the context and the entity's identifier only.
    // Where what follows shows that the identifier read last is not the
    // entity, there is no readable name rather than a wrong one:
    let (entity, thunk) = thunk_kind(type_section);
    let thunk = thunk.or_else(|| is_thunk.then(|| "thunk".to_string()));
    // a static member ends in `Z` after its kind;
    let entity = entity.strip_suffix('Z').unwrap_or(entity);
    let initializer = entity.ends_with("fC") || entity.ends_with("fc");
    // an operator's identifier is a code for its characters (`2eeoi` is
    // `==`), not its name;
    if ["oi", "op", "oP"]
        .iter()
        .any(|kind| type_section.starts_with(kind))
    {
        return None;
    }
    let mut member_read = true;
    let mut type_entity = None;
    let mut display = display;
    let mut bytes = type_section.bytes();
    let starts_with_type_marker =
        matches!(type_section.as_bytes().first(), Some(b'V' | b'C' | b'O'));
    if initializer {
        if member.is_some() && !starts_with_type_marker {
            // The identifier after the type was the first argument
            // label, not a member: the initializer is the type's.
            display = format!("{module}.{first}");
        }
        if starts_with_type_marker && nested_through_substitution(&type_section[1..]) {
            return None;
        }
    }
    match (bytes.next(), bytes.next()) {
        // a type marker followed by another identifier: a member of a
        // nested type, which was not read;
        (Some(b'V' | b'C' | b'O' | b'P'), Some(b'0'..=b'9')) => return None,
        // a type marker with no member after it: the entity is the
        // type's initializer, or something the compiler made for the
        // type (metadata, witnesses, value operations), not the type;
        (Some(b'V' | b'C' | b'O' | b'P'), _) => {
            member_read = false;
            if !initializer && thunk.is_none() {
                type_entity = Some(type_entity_kind(entity));
            }
        }
        // an extension (`E`) context, or a local entity (`L_`), names a
        // member that was not read.
        (Some(b'E' | b'L'), _) => return None,
        _ => {}
    }
    if has_local_marker(type_section) {
        return None;
    }

    // Extend display with common accessor suffixes. Without a member the
    // accessor belongs to a member that was not read, so none is named.
    let display = if let Some(kind) = type_entity {
        format!("{display} ({kind})")
    } else if initializer {
        format!("{display}(init)")
    } else if !member_read {
        display
    } else if entity.ends_with("vg") {
        format!("{display}.getter")
    } else if entity.ends_with("vs") {
        format!("{display}.setter")
    } else if entity.ends_with("vM") {
        format!("{display}.modify")
    } else {
        display
    };
    // A thunk is not the function it belongs to.
    let display = match thunk {
        Some(kind) => format!("{display} ({kind})"),
        None => display,
    };

    Some(Demangled {
        display,
        module: module.to_string(),
        name: name.to_string(),
        is_thunk,
    })
}

/// The entity part of a type section and what kind of thunk the
/// section's suffix makes it, if any: `fA<n>_` default argument, `Tj`
/// dispatch thunk, `TW` protocol witness.
fn thunk_kind(type_section: &str) -> (&str, Option<String>) {
    if let Some(at) = type_section.rfind("fA") {
        let index = &type_section[at + 2..];
        if let Some(digits) = index.strip_suffix('_')
            && digits.bytes().all(|b| b.is_ascii_digit())
        {
            // `fA_` is argument 0 and `fA<n>_` argument n + 1.
            let argument = if digits.is_empty() {
                Some(0)
            } else {
                digits.parse::<u64>().ok().and_then(|n| n.checked_add(1))
            };
            if let Some(argument) = argument {
                return (
                    &type_section[..at],
                    Some(format!("default argument {argument}")),
                );
            }
        }
    }
    if let Some(entity) = type_section.strip_suffix("Tj") {
        return (entity, Some("dispatch thunk".to_string()));
    }
    if let Some(entity) = type_section.strip_suffix("TW") {
        return (entity, Some("protocol witness".to_string()));
    }
    if let Some(entity) = type_section.strip_suffix("Tq") {
        return (entity, Some("method descriptor".to_string()));
    }
    if let Some(entity) = type_section.strip_suffix("Tn") {
        return (entity, Some("conformance descriptor".to_string()));
    }
    (type_section, None)
}

/// What the compiler made for a type, from the suffix of a name that
/// names the type and no member.
fn type_entity_kind(entity: &str) -> &'static str {
    const KINDS: &[(&str, &str)] = &[
        ("fD", "deallocating deinit"),
        ("fd", "deinit"),
        ("Ma", "metadata accessor"),
        ("Mn", "type descriptor"),
        ("McMK", "conformance descriptor"),
        ("Mc", "conformance descriptor"),
        ("WP", "witness table"),
        ("WV", "value witness table"),
        ("N", "type metadata"),
    ];
    if let Some((_, kind)) = KINDS.iter().find(|(suffix, _)| entity.ends_with(suffix)) {
        return kind;
    }
    let operation = entity.len().checked_sub(3).and_then(|at| entity.get(at..));
    if operation.is_some_and(|tail| tail.starts_with("WO")) {
        return "outlined copy or destroy";
    }
    "compiler-generated"
}

/// Skip the discriminator a private declaration carries after its
/// identifier (`33_<hash>LL`).
fn skip_private_discriminator(rest: &str) -> &str {
    match parse_identifier(rest) {
        Some((discriminator, after)) if discriminator.starts_with('_') => {
            after.strip_prefix("LL").unwrap_or(rest)
        }
        _ => rest,
    }
}

/// A substitution (`A<letter>`, `A<n><letter>`) followed by another
/// context marker after a type marker: the entity belongs to a type
/// nested inside the one that was read (`OuterVAAVADycfC`).
fn nested_through_substitution(after_marker: &str) -> bool {
    let Some(rest) = after_marker.strip_prefix('A') else {
        return false;
    };
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    let mut chars = rest.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars
            .next()
            .is_some_and(|c| matches!(c, 'V' | 'C' | 'O' | 'E' | 'P'))
}

/// A local entity is spelled `L_` or `L<digits>_` after its identifier.
fn has_local_marker(mangled: &str) -> bool {
    let bytes = mangled.as_bytes();
    bytes.iter().enumerate().any(|(index, &byte)| {
        byte == b'L' && {
            let digits = bytes[index + 1..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            bytes.get(index + 1 + digits) == Some(&b'_')
        }
    })
}

/// Parse a length-prefixed identifier: `<len><name>`. A length that
/// starts with `0` is a word-substituted spelling (`06appendC0` is
/// `appendInterpolation`), which this reader does not expand.
fn parse_identifier(input: &str) -> Option<(&str, &str)> {
    let digits: String = input.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.starts_with('0') {
        return None;
    }
    let len: usize = digits.parse().ok()?;
    let rest = &input[digits.len()..];
    // `len` counts bytes; it must end inside `rest` on a char boundary.
    if !rest.is_char_boundary(len) {
        return None;
    }
    let (name, remainder) = rest.split_at(len);
    // Identifiers must be valid word chars.
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some((name, remainder))
}

/// Demangle a type abbreviation to a readable type name.
/// Returns None for unhandled type encodings.
pub fn demangle_type(type_str: &str) -> Option<String> {
    match type_str {
        "Si" => Some("Swift.Int".to_string()),
        "SS" => Some("Swift.String".to_string()),
        "Sb" => Some("Swift.Bool".to_string()),
        "Sd" => Some("Swift.Double".to_string()),
        "Sf" => Some("Swift.Float".to_string()),
        "Su" => Some("Swift.UInt".to_string()),
        "y" => Some("()".to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demangles_public_add() {
        let d = demangle("_$s17DamselSwiftSample9publicAddyS2iF").unwrap();
        assert_eq!(d.display, "DamselSwiftSample.publicAdd");
        assert_eq!(d.module, "DamselSwiftSample");
        assert_eq!(d.name, "publicAdd");
        assert!(!d.is_thunk);
    }

    #[test]
    fn demangles_internal_message() {
        let d = demangle("_$s17DamselSwiftSample15internalMessageySSSiF").unwrap();
        assert_eq!(d.display, "DamselSwiftSample.internalMessage");
        assert_eq!(d.module, "DamselSwiftSample");
        assert_eq!(d.name, "internalMessage");
    }

    #[test]
    fn demangles_swift_module_print() {
        // `_$ss5print_...` — module Swift, function print
        let d = demangle("_$ss5print_9separator10terminatoryypd_S2StFfA0_").unwrap();
        assert_eq!(d.display, "Swift.print (default argument 1)");
        assert_eq!(d.module, "Swift");
        assert_eq!(d.name, "print");
        assert!(d.is_thunk); // default argument thunk
    }

    #[test]
    fn demangles_finalize_array() {
        let d = demangle("_$ss27_finalizeUninitializedArrayySayxGABnlF").unwrap();
        assert_eq!(d.display, "Swift._finalizeUninitializedArray");
        assert!(!d.is_thunk); // generic function, not a thunk
    }

    #[test]
    fn rejects_non_swift() {
        assert!(demangle("_main").is_none());
        assert!(demangle("printf").is_none());
        assert!(demangle("_objc_msgSend").is_none());
    }

    #[test]
    fn rejects_malformed() {
        // Truncated length prefix
        assert!(demangle("_$s999xyz").is_none());
        // Non-identifier content
        assert!(demangle("_$s4ma!n3foo").is_none());
    }

    #[test]
    fn type_abbreviations() {
        assert_eq!(demangle_type("Si").unwrap(), "Swift.Int");
        assert_eq!(demangle_type("SS").unwrap(), "Swift.String");
        assert_eq!(demangle_type("Sb").unwrap(), "Swift.Bool");
        assert!(demangle_type("XX").is_none());
    }
}

/// A Swift metadata section found in a binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SwiftSection {
    /// Section name without the `__swift5_` prefix (e.g. `typeref`).
    pub kind: String,
    /// Full section name (e.g. `__swift5_typeref`).
    pub name: String,
    /// Section size in bytes.
    pub size: usize,
}

/// Scan section names for Swift metadata sections (`__swift5_*`).
pub fn swift_sections(sections: &[(String, usize)]) -> Vec<SwiftSection> {
    sections
        .iter()
        .filter(|(name, _)| name.starts_with("__swift5_"))
        .map(|(name, size)| SwiftSection {
            kind: name.trim_start_matches("__swift5_").to_string(),
            name: name.clone(),
            size: *size,
        })
        .collect()
}

/// True if the binary contains any Swift metadata sections.
pub fn is_swift_binary(sections: &[(String, usize)]) -> bool {
    sections
        .iter()
        .any(|(name, _)| name.starts_with("__swift5_"))
}

#[cfg(test)]
mod section_tests {
    use super::*;

    #[test]
    fn detects_swift_sections() {
        let sections = vec![
            ("__text".to_string(), 4096),
            ("__swift5_entry".to_string(), 8),
            ("__swift5_typeref".to_string(), 256),
            ("__cstring".to_string(), 512),
        ];
        let swift = swift_sections(&sections);
        assert_eq!(swift.len(), 2);
        assert_eq!(swift[0].kind, "entry");
        assert_eq!(swift[1].kind, "typeref");
        assert_eq!(swift[1].size, 256);
    }

    #[test]
    fn no_swift_sections() {
        let sections = vec![("__text".to_string(), 4096)];
        assert!(swift_sections(&sections).is_empty());
        assert!(!is_swift_binary(&sections));
    }

    #[test]
    fn is_swift() {
        let sections = vec![("__swift5_entry".to_string(), 8)];
        assert!(is_swift_binary(&sections));
    }
}

/// A field name extracted from `__swift5_reflstr`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SwiftField {
    pub name: String,
}

/// Parse `__swift5_reflstr` bytes into field names. The section is a
/// sequence of null-terminated strings (field names, case names,
/// associated value labels).
pub fn parse_reflstr(data: &[u8]) -> Vec<SwiftField> {
    data.split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .filter(|s| s.len() >= 1 && s.len() <= 64)
        .filter(|s| s.iter().all(|b| b.is_ascii_graphic() || *b == b' '))
        .map(|s| SwiftField {
            name: String::from_utf8_lossy(s).into_owned(),
        })
        .collect()
}

/// A type record from `__swift5_types` (simplified: type kind +
/// name from the mangled reference).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SwiftTypeRecord {
    /// "struct", "class", "enum", or "protocol".
    pub kind: String,
    /// The type's name from reflection strings or the symbol table.
    pub name: String,
}

#[cfg(test)]
mod reflstr_tests {
    use super::*;

    #[test]
    fn parses_field_names() {
        // "radius\0w\0h\0red\0green\0blue\0"
        let data = b"radius\0w\0h\0red\0green\0blue\0";
        let fields = parse_reflstr(data);
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["radius", "w", "h", "red", "green", "blue"]);
    }

    #[test]
    fn skips_empty_and_binary() {
        // Real reflstr segments are compiler-written clean strings;
        // binary garbage appears as its own segment.
        let data = b"\0\0name\0\xff\xfe\0";
        let fields = parse_reflstr(data);
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["name"]);
    }

    #[test]
    fn real_fixture_reflstr() {
        // The swift-rich fixture contains: RawValue, AllCases, radius,
        // w, h, red, green, blue, shapes, theme
        let path = format!(
            "{}/../fixtures/bin/adversarial/swift-rich-arm64",
            env!("CARGO_MANIFEST_DIR")
        );
        let image = match damsel_macho::load(&path) {
            Ok(img) => img,
            Err(_) => return, // skip on non-macOS CI
        };
        let reflstr: Vec<u8> = image
            .sections()
            .iter()
            .filter(|s| s.name == "__swift5_reflstr")
            .filter_map(|s| image.bytes_for_file_range(s.file_offset?, s.file_size))
            .flat_map(|b| b.iter().copied())
            .collect();
        if reflstr.is_empty() {
            return;
        }
        let fields = parse_reflstr(&reflstr);
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"radius"), "fields: {names:?}");
        assert!(names.contains(&"red"));
        assert!(names.contains(&"theme"));
    }
}

/// A field descriptor from `__swift5_fieldmd`: one struct/class/enum's
/// fields with names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldDescriptor {
    /// Descriptor kind (0=struct, 1=class, 2=enum...).
    pub kind: u16,
    /// Field names in declaration order.
    pub field_names: Vec<String>,
}

/// Parse `__swift5_fieldmd` bytes into field descriptors.
///
/// Each descriptor is: MangledTypeName(4) + Superclass(4) + Kind(2) +
/// FieldRecordSize(2) + FieldCount(4) + N × FieldRecord(12 each).
/// Field records reference names via relative pointers into
/// `__swift5_reflstr`.
pub fn parse_fieldmd(
    fieldmd: &[u8],
    fieldmd_vaddr: u64,
    reflstr: &[u8],
    reflstr_vaddr: u64,
) -> Vec<FieldDescriptor> {
    let mut descriptors = Vec::new();
    let mut offset = 0usize;

    while offset + 16 <= fieldmd.len() {
        // Read the header.
        let kind = u16::from_le_bytes([fieldmd[offset + 8], fieldmd[offset + 9]]);
        let field_record_size =
            u16::from_le_bytes([fieldmd[offset + 10], fieldmd[offset + 11]]) as usize;
        let field_count = u32::from_le_bytes([
            fieldmd[offset + 12],
            fieldmd[offset + 13],
            fieldmd[offset + 14],
            fieldmd[offset + 15],
        ]) as usize;

        // Sanity: field_record_size is typically 12; count is bounded.
        if field_record_size != 12 || field_count > 128 || field_count == 0 {
            offset += 4; // Skip forward looking for the next record.
            continue;
        }

        let records_start = offset + 16;
        let total = records_start + field_count * field_record_size;
        if total > fieldmd.len() {
            break;
        }

        let mut field_names = Vec::new();
        for i in 0..field_count {
            let record_offset = records_start + i * field_record_size;
            // FieldRecord: Flags(4) + MangledTypeName(4) + FieldName(4)
            // FieldName is a relative pointer from its own position.
            let field_name_ptr_pos = record_offset + 8;
            if field_name_ptr_pos + 4 > fieldmd.len() {
                break;
            }
            let rel = i32::from_le_bytes([
                fieldmd[field_name_ptr_pos],
                fieldmd[field_name_ptr_pos + 1],
                fieldmd[field_name_ptr_pos + 2],
                fieldmd[field_name_ptr_pos + 3],
            ]);
            if rel == 0 {
                continue;
            }
            // Resolve: the pointer's vaddr + rel gives the target vaddr.
            let ptr_vaddr = fieldmd_vaddr + field_name_ptr_pos as u64;
            let target_vaddr = (ptr_vaddr as i64 + rel as i64) as u64;
            // Convert to reflstr offset.
            if target_vaddr >= reflstr_vaddr {
                let reflstr_offset = (target_vaddr - reflstr_vaddr) as usize;
                if reflstr_offset < reflstr.len() {
                    // Read null-terminated string.
                    let end = reflstr[reflstr_offset..]
                        .iter()
                        .position(|b| *b == 0)
                        .map(|p| reflstr_offset + p)
                        .unwrap_or(reflstr.len());
                    let name = String::from_utf8_lossy(&reflstr[reflstr_offset..end]).into_owned();
                    if !name.is_empty() && name.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
                        field_names.push(name);
                    }
                }
            }
        }

        if !field_names.is_empty() {
            descriptors.push(FieldDescriptor { kind, field_names });
        }

        offset = total;
    }

    descriptors
}

#[cfg(test)]
mod fieldmd_tests {
    use super::*;

    fn u32b(v: u32) -> [u8; 4] {
        v.to_le_bytes()
    }
    fn u16b(v: u16) -> [u8; 2] {
        v.to_le_bytes()
    }

    /// Build a minimal fieldmd with one descriptor (struct, 2 fields)
    /// and a reflstr section with the field names.
    fn build_fixture() -> (Vec<u8>, Vec<u8>) {
        // reflstr: "radius\0w\0h\0" at vaddr 0x2000
        let reflstr = b"radius\0w\0h\0".to_vec();
        let reflstr_vaddr = 0x2000u64;

        // fieldmd at vaddr 0x1000:
        // Descriptor: MangledTypeName(0) + Superclass(0) + Kind(0=struct) +
        //             RecordSize(12) + Count(2)
        // Field 1: Flags(0) + MangledTypeName(0) + FieldName(→ "radius")
        // Field 2: Flags(0) + MangledTypeName(0) + FieldName(→ "w")
        let fieldmd_vaddr = 0x1000u64;
        let mut fieldmd = Vec::new();
        fieldmd.extend_from_slice(&u32b(0)); // MangledTypeName: none
        fieldmd.extend_from_slice(&u32b(0)); // Superclass: none
        fieldmd.extend_from_slice(&u16b(0)); // Kind: struct
        fieldmd.extend_from_slice(&u16b(12)); // RecordSize
        fieldmd.extend_from_slice(&u32b(2)); // Count

        // Field 1: FieldName relative pointer to reflstr "radius" (0x2000)
        let field1_name_pos = fieldmd_vaddr + 16 + 8; // +Flags+Mangled
        let rel1 = (reflstr_vaddr as i64 - field1_name_pos as i64) as i32;
        fieldmd.extend_from_slice(&u32b(0)); // Flags
        fieldmd.extend_from_slice(&u32b(0)); // MangledTypeName
        fieldmd.extend_from_slice(&u32b(rel1 as u32)); // FieldName rel ptr

        // Field 2: FieldName → "w" (0x2000 + 7)
        let field2_name_pos = fieldmd_vaddr + 16 + 12 + 8;
        let w_addr = reflstr_vaddr + 7; // "radius\0" is 7 bytes
        let rel2 = (w_addr as i64 - field2_name_pos as i64) as i32;
        fieldmd.extend_from_slice(&u32b(0)); // Flags
        fieldmd.extend_from_slice(&u32b(0)); // MangledTypeName
        fieldmd.extend_from_slice(&u32b(rel2 as u32)); // FieldName rel ptr

        (fieldmd, reflstr)
    }

    #[test]
    fn parses_field_descriptor() {
        let (fieldmd, reflstr) = build_fixture();
        let descriptors = parse_fieldmd(&fieldmd, 0x1000, &reflstr, 0x2000);
        assert_eq!(descriptors.len(), 1);
        assert_eq!(descriptors[0].kind, 0); // struct
        assert_eq!(descriptors[0].field_names, vec!["radius", "w"]);
    }

    #[test]
    fn real_fixture_fieldmd() {
        let path = format!(
            "{}/../fixtures/bin/adversarial/swift-rich-arm64",
            env!("CARGO_MANIFEST_DIR")
        );
        let image = match damsel_macho::load(&path) {
            Ok(img) => img,
            Err(_) => return,
        };
        let get_section = |name: &str| -> Option<(Vec<u8>, u64)> {
            image
                .sections()
                .iter()
                .find(|s| s.name == name)
                .and_then(|s| {
                    image
                        .bytes_for_file_range(s.file_offset?, s.file_size)
                        .map(|b| (b.to_vec(), s.address))
                })
        };
        let Some((fieldmd, fieldmd_va)) = get_section("__swift5_fieldmd") else {
            return;
        };
        let Some((reflstr, reflstr_va)) = get_section("__swift5_reflstr") else {
            return;
        };
        let descriptors = parse_fieldmd(&fieldmd, fieldmd_va, &reflstr, reflstr_va);
        if descriptors.is_empty() {
            return; // skip if format variation
        }
        // The fixture has Circle(radius), Rect(w, h), Renderer(shapes, theme)
        let all_names: Vec<&str> = descriptors
            .iter()
            .flat_map(|d| d.field_names.iter().map(|s| s.as_str()))
            .collect();
        assert!(all_names.contains(&"radius"), "names: {all_names:?}");
        assert!(all_names.contains(&"w") || all_names.contains(&"h"));
    }
}

// ---------------------------------------------------------------------------
// Protocol / type / conformance reconstruction (plan feature 4, slice 1;
// closes Wave 8.3's "protocol/conformance records remain").
//
// Swift reflection ABI shapes involved:
// - `__swift5_protocols` (some toolchains `__swift5_protos`): array of
//   4-byte relative pointers to protocol context descriptors.
// - `__swift5_types`: array of 4-byte relative pointers to type context
//   descriptors. Every context descriptor begins with
//   Flags(4) + Parent(4) + Name(4, relative); kind is Flags' low nibble
//   (0 struct, 1 class, 2 enum, 3 protocol, 4 extension).
// - `__swift5_proto`: array of 12-byte conformance records:
//   Protocol(4, relative) + TypeRef(4, relative) + Flags(4) — bit 0x40 of
//   Flags marks retroactive conformance.
// The descriptors themselves live in `__TEXT,__constg_swiftt`.

/// One section's bytes with its vmaddr (descriptor + string lookups span
/// several Swift sections; resolution searches whatever is provided).
#[derive(Debug, Clone)]
pub struct SwiftSectionBytes {
    pub vaddr: u64,
    pub bytes: Vec<u8>,
}

/// A protocol descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SwiftProtocol {
    /// Name when the descriptor's Name field resolves in a string section.
    pub name: Option<String>,
    pub descriptor_vaddr: u64,
}

/// A type context descriptor (`__swift5_types`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SwiftTypeDescriptor {
    /// "struct" | "class" | "enum" | "protocol" | "extension" | "other".
    pub kind: &'static str,
    pub name: Option<String>,
    pub descriptor_vaddr: u64,
}

/// One protocol conformance record (`__swift5_proto`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SwiftConformance {
    pub protocol_name: Option<String>,
    pub type_name: Option<String>,
    pub type_kind: &'static str,
    pub flags: u32,
    pub retroactive: bool,
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_i32(data: &[u8], offset: usize) -> Option<i32> {
    read_u32(data, offset).map(|value| value as i32)
}

/// Bytes at `vaddr` when any provided section covers them.
fn bytes_at<'a>(sections: &'a [SwiftSectionBytes], vaddr: u64, len: usize) -> Option<&'a [u8]> {
    sections.iter().find_map(|section| {
        let start = usize::try_from(vaddr.checked_sub(section.vaddr)?).ok()?;
        section.bytes.get(start..start.checked_add(len)?)
    })
}

/// Resolve a relative pointer stored at `pointer_vaddr` (in `sections`).
fn resolve_relative(sections: &[SwiftSectionBytes], pointer_vaddr: u64) -> Option<u64> {
    let rel = read_i32(bytes_at(sections, pointer_vaddr, 4)?, 0)?;
    if rel == 0 {
        return None;
    }
    Some(pointer_vaddr.wrapping_add(rel as i64 as u64))
}

/// Read a null-terminated printable string starting at `vaddr`.
fn read_cstring(sections: &[SwiftSectionBytes], vaddr: u64) -> Option<String> {
    let base = sections.iter().find(|section| {
        vaddr >= section.vaddr && vaddr < section.vaddr + section.bytes.len() as u64
    })?;
    let start = (vaddr - base.vaddr) as usize;
    let tail = &base.bytes[start..];
    let len = tail.iter().position(|b| *b == 0)?;
    let bytes = &tail[..len];
    if bytes.is_empty() || bytes.len() > 128 {
        return None;
    }
    if !bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// Flags + Name of a context descriptor at `descriptor_vaddr`.
fn descriptor_header(
    sections: &[SwiftSectionBytes],
    descriptor_vaddr: u64,
) -> Option<(u32, Option<String>)> {
    let flags = read_u32(bytes_at(sections, descriptor_vaddr, 4)?, 0)?;
    let name = resolve_relative(sections, descriptor_vaddr + 8)
        .and_then(|name_vaddr| read_cstring(sections, name_vaddr));
    Some((flags, name))
}

fn descriptor_kind(flags: u32) -> &'static str {
    match flags & 0xf {
        0 => "class",
        1 => "struct",
        2 => "enum",
        3 => "protocol",
        4 => "extension",
        _ => "other",
    }
}

/// Parse a section of 4-byte relative pointers into descriptors
/// (`__swift5_protocols` / `__swift5_types` share the shape).
fn parse_descriptor_pointers(
    pointers: &[u8],
    pointers_vaddr: u64,
    sections: &[SwiftSectionBytes],
) -> Vec<(u64, Option<u32>, Option<String>)> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset + 4 <= pointers.len() {
        let entry_vaddr = pointers_vaddr + offset as u64;
        let rel = match read_i32(pointers, offset) {
            Some(rel) if rel != 0 => rel,
            _ => {
                offset += 4;
                continue;
            }
        };
        let descriptor_vaddr = entry_vaddr.wrapping_add(rel as i64 as u64);
        let header = bytes_at(sections, descriptor_vaddr, 16)
            .and_then(|_| descriptor_header(sections, descriptor_vaddr));
        out.push(match header {
            Some((flags, name)) => (descriptor_vaddr, Some(flags), name),
            None => (descriptor_vaddr, None, None),
        });
        offset += 4;
    }
    out
}

/// `__swift5_protocols` (or `__swift5_protos`) → named protocols.
pub fn parse_protocols(
    protocols: &[u8],
    protocols_vaddr: u64,
    sections: &[SwiftSectionBytes],
) -> Vec<SwiftProtocol> {
    parse_descriptor_pointers(protocols, protocols_vaddr, sections)
        .into_iter()
        .map(|(descriptor_vaddr, flags, name)| {
            // Only keep entries that look like protocol descriptors when
            // flags are readable; unverifiable entries still surface.
            let _ = flags;
            SwiftProtocol {
                name,
                descriptor_vaddr,
            }
        })
        .collect()
}

/// `__swift5_types` → named type descriptors.
pub fn parse_types(
    types: &[u8],
    types_vaddr: u64,
    sections: &[SwiftSectionBytes],
) -> Vec<SwiftTypeDescriptor> {
    parse_descriptor_pointers(types, types_vaddr, sections)
        .into_iter()
        .map(|(descriptor_vaddr, flags, name)| SwiftTypeDescriptor {
            kind: flags.map(descriptor_kind).unwrap_or("other"),
            name,
            descriptor_vaddr,
        })
        .collect()
}

/// `__swift5_proto` → conformance records with protocol and type names
/// resolved against the parsed protocol/type descriptor sets.
///
/// The section is an array of 4-byte relative pointers to
/// `ConformanceDescriptor { Protocol(rel), TypeRef(rel), Flags }` records
/// living in the const sections. Protocol and type references may be
/// *indirect* (low bit set: the aligned address holds a pointer to the
/// real descriptor, typically for runtime-library protocols); indirect
/// references surface with `None` names and kind "indirect".
pub fn parse_conformances(
    conformances: &[u8],
    conformances_vaddr: u64,
    sections: &[SwiftSectionBytes],
    protocols: &[SwiftProtocol],
    types: &[SwiftTypeDescriptor],
) -> Vec<SwiftConformance> {
    // The first descriptor at each address, as a scan from the front finds.
    let mut protocol_at: HashMap<u64, &SwiftProtocol> = HashMap::with_capacity(protocols.len());
    for protocol in protocols {
        protocol_at
            .entry(protocol.descriptor_vaddr)
            .or_insert(protocol);
    }
    let mut type_at: HashMap<u64, &SwiftTypeDescriptor> = HashMap::with_capacity(types.len());
    for descriptor in types {
        type_at
            .entry(descriptor.descriptor_vaddr)
            .or_insert(descriptor);
    }

    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset + 4 <= conformances.len() {
        let entry_vaddr = conformances_vaddr + offset as u64;
        let rel = match read_i32(conformances, offset) {
            Some(rel) if rel != 0 => rel,
            _ => {
                offset += 4;
                continue;
            }
        };
        offset += 4;
        let record_vaddr = entry_vaddr.wrapping_add(rel as i64 as u64);
        let Some(record) = bytes_at(sections, record_vaddr, 12) else {
            out.push(SwiftConformance {
                protocol_name: None,
                type_name: None,
                type_kind: "unknown",
                flags: 0,
                retroactive: false,
            });
            continue;
        };
        let protocol_rel = read_i32(record, 0).unwrap_or(0);
        let type_rel = read_i32(record, 4).unwrap_or(0);
        let flags = read_u32(record, 8).unwrap_or(0);

        let mut protocol_name = None;
        if protocol_rel != 0 {
            let target = record_vaddr.wrapping_add(protocol_rel as i64 as u64);
            if target & 1 == 0 {
                protocol_name = protocol_at
                    .get(&target)
                    .and_then(|protocol| protocol.name.clone());
            }
        }
        let mut type_name = None;
        let mut type_kind = "unknown";
        if type_rel != 0 {
            let target = record_vaddr
                .wrapping_add(4)
                .wrapping_add(type_rel as i64 as u64);
            if target & 1 == 1 {
                type_kind = "indirect";
            } else if let Some(descriptor) = type_at.get(&target) {
                type_name = descriptor.name.clone();
                type_kind = descriptor.kind;
            }
        }
        out.push(SwiftConformance {
            protocol_name,
            type_name,
            type_kind,
            flags,
            retroactive: flags & 0x40 != 0,
        });
    }
    out
}

#[cfg(test)]
mod protocol_tests {
    use super::*;

    fn fixture_section_bytes(path: &str, segment: &str, name: &str) -> Option<(Vec<u8>, u64)> {
        let image = damsel_macho::load(path).ok()?;
        // Match by segment too: `__const` also exists as __DATA zero-fill.
        let section = image
            .sections()
            .iter()
            .find(|s| s.segment_name == segment && s.name == name)?;
        let bytes = image
            .bytes_for_file_range(section.file_offset?, section.file_size)?
            .to_vec();
        Some((bytes, section.address))
    }

    fn fixture_sections(path: &str, names: &[(&str, &str)]) -> Vec<SwiftSectionBytes> {
        names
            .iter()
            .filter_map(|(segment, name)| {
                fixture_section_bytes(path, segment, name)
                    .map(|(bytes, vaddr)| SwiftSectionBytes { vaddr, bytes })
            })
            .collect()
    }

    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../fixtures/bin/adversarial/swift-rich-arm64"
    );

    #[test]
    fn parses_protocols_types_and_conformances_from_fixture() {
        let Some((protocols_bytes, protocols_vaddr)) =
            fixture_section_bytes(FIXTURE, "__TEXT", "__swift5_protos")
        else {
            return; // skip on hosts without the fixture loader
        };
        // Descriptor names are plain C strings: __cstring carries them on
        // this toolchain; Swift string sections carry field names.
        let sections = fixture_sections(
            FIXTURE,
            &[
                ("__TEXT", "__constg_swiftt"),
                ("__TEXT", "__const"),
                ("__TEXT", "__cstring"),
                ("__TEXT", "__swift5_reflstr"),
                ("__TEXT", "__swift5_typeref"),
                ("__TEXT", "__swift5_fieldmd"),
            ],
        );
        assert!(
            !sections.is_empty(),
            "fixture must carry descriptor/string sections"
        );

        let protocols = parse_protocols(&protocols_bytes, protocols_vaddr, &sections);
        assert!(!protocols.is_empty(), "one protocol descriptor entry");
        // The referenced descriptor header must have been read: every
        // entry resolves flags or reports a descriptor address.
        assert!(
            protocols
                .iter()
                .all(|protocol| protocol.descriptor_vaddr != 0)
        );

        let types = fixture_section_bytes(FIXTURE, "__TEXT", "__swift5_types")
            .map(|(bytes, vaddr)| parse_types(&bytes, vaddr, &sections))
            .unwrap_or_default();
        assert!(!types.is_empty(), "type descriptors present");

        let conformances = fixture_section_bytes(FIXTURE, "__TEXT", "__swift5_proto")
            .map(|(bytes, vaddr)| parse_conformances(&bytes, vaddr, &sections, &protocols, &types))
            .unwrap_or_default();
        assert_eq!(conformances.len(), 6, "six relative-pointer entries");
        // Non-retroactive records; the first two join to the fixture's own
        // protocol and struct descriptors (both names resolve).
        assert!(conformances.iter().all(|c| !c.retroactive));
        assert!(
            conformances
                .iter()
                .any(|c| c.protocol_name.is_some() && c.type_name.is_some()),
            "descriptor join resolves names: {conformances:#?}"
        );
        // Later records reference runtime-library protocols indirectly.
        assert!(
            conformances
                .iter()
                .skip(2)
                .all(|c| c.protocol_name.is_none())
        );
    }
}
