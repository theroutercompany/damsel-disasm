//! User type declarations (plan feature 7, slice 1): structs persisted
//! through the fact store and applied to pseudocode rendering.
//!
//! v1 ships the *persistence and application contract*: `damsel type`
//! declares structs (`damsel type <project> --struct NAME
//! --field offset:type ...`), stored as annotation facts (`type_struct`
//! kind, actor-scoped like every annotation) and applied by the
//! pseudocode renderer — `x0 = &x1[0x10]` for a field offset inside a
//! typed pointer becomes `x0 = &typed_ptr->field`. DWARF/dSYM import and
//! inference arrive on this contract.

use damsel_project::{
    AnnotationKind, ProjectStore, StoreHandle, put_annotation, remove_annotation,
};
use std::collections::BTreeMap;

/// The user-type annotation kind (annotation facts with structured
/// payloads: `struct|{"name":NAME,"fields":[{"offset":N,"type":T,"name":F},…]}`).
pub const TYPE_FACT_MARKER: &str = "struct";

/// A declared struct field.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StructField {
    pub offset: u64,
    pub type_name: String,
    pub field_name: String,
}

/// A declared struct.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StructDecl {
    pub name: String,
    pub fields: Vec<StructField>,
}

impl StructDecl {
    /// Encode into the annotation payload format: `struct|` and the
    /// declaration as JSON, so names keep every character.
    pub fn payload(&self) -> String {
        let fields: Vec<serde_json::Value> = self
            .fields
            .iter()
            .map(|field| {
                serde_json::json!({
                    "offset": field.offset,
                    "type": field.type_name,
                    "name": field.field_name,
                })
            })
            .collect();
        format!(
            "{TYPE_FACT_MARKER}|{}",
            serde_json::json!({ "name": self.name, "fields": fields })
        )
    }

    /// Decode from the annotation payload format, or from the format of
    /// earlier versions (`struct|NAME|0xOFF:TYPE:FIELD,...`).
    pub fn parse_payload(payload: &str) -> Option<Self> {
        let body = payload.strip_prefix(TYPE_FACT_MARKER)?.strip_prefix('|')?;
        if let Some(decl) = Self::parse_json(body) {
            return Some(decl);
        }
        let mut parts = body.split('|');
        let name = parts.next()?.to_string();
        let mut fields = Vec::new();
        for field in parts.next()?.split(',').filter(|s| !s.is_empty()) {
            let mut segments = field.splitn(3, ':');
            let offset = u64::from_str_radix(segments.next()?.trim_start_matches("0x"), 16).ok()?;
            fields.push(StructField {
                offset,
                type_name: segments.next()?.to_string(),
                field_name: segments.next()?.to_string(),
            });
        }
        Some(StructDecl { name, fields })
    }

    fn parse_json(body: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(body).ok()?;
        let mut fields = Vec::new();
        for field in value.get("fields")?.as_array()? {
            fields.push(StructField {
                offset: field.get("offset")?.as_u64()?,
                type_name: field.get("type")?.as_str()?.to_string(),
                field_name: field.get("name")?.as_str()?.to_string(),
            });
        }
        Some(StructDecl {
            name: value.get("name")?.as_str()?.to_string(),
            fields,
        })
    }

    /// Field at exact offset.
    pub fn field_at(&self, offset: u64) -> Option<&StructField> {
        self.fields.iter().find(|field| field.offset == offset)
    }
}

/// The user-type environment: declared structs plus pointer bindings
/// (base name → struct name), offset-applied.
#[derive(Debug, Clone, Default)]
pub struct TypeTable {
    pub structs: BTreeMap<String, StructDecl>,
    /// Base pointer name (lowercased) → struct name.
    pub bindings: BTreeMap<String, String>,
}

impl TypeTable {
    /// Load the table from a project's type annotations (actor-agnostic:
    /// user and model types apply equally).
    pub fn from_store(store: &StoreHandle) -> Result<Self, String> {
        let annotations = damsel_project::list_annotations(store).map_err(|e| e.to_string())?;
        Ok(Self::from_annotations(annotations))
    }

    /// Build the table from annotations already listed (for a caller that
    /// has read the project's facts once and lists them itself).
    pub fn from_annotations(
        annotations: impl IntoIterator<Item = damsel_project::AnnotationRecord>,
    ) -> Self {
        let mut table = TypeTable::default();
        for annotation in annotations {
            if annotation.kind != AnnotationKind::Tag {
                continue;
            }
            if let Some(decl) = StructDecl::parse_payload(&annotation.value) {
                table.structs.insert(decl.name.clone(), decl);
                continue;
            }
            if let Some((register, struct_name)) = parse_bind_payload(&annotation.value) {
                table
                    .bindings
                    .insert(register.to_ascii_lowercase(), struct_name);
            }
        }
        table
    }

    /// Declare (or replace) a struct through the annotation layer.
    pub fn declare(store: &mut StoreHandle, decl: &StructDecl, actor: &str) -> Result<(), String> {
        let object = damsel_project::ObjectId::new("type", format!("struct:{}", decl.name));
        replace_tag(store, &object, &decl.payload(), actor)
    }

    /// Bind a base pointer name to a declared struct (annotation layer,
    /// actor-scoped, re-bind = replace).
    pub fn bind(
        store: &mut StoreHandle,
        register: &str,
        struct_name: &str,
        actor: &str,
    ) -> Result<(), String> {
        let object = damsel_project::ObjectId::new(
            "type",
            format!("bind:{}", register.to_ascii_lowercase()),
        );
        let payload = format!(
            "bind|{}",
            serde_json::json!({ "reg": register, "struct": struct_name })
        );
        replace_tag(store, &object, &payload, actor)
    }

    /// Apply typed field names to a base-relative access: given the
    /// pointer's base value expression text and a displacement, render
    /// `base->field` when a struct field matches the offset.
    pub fn render_field_access(&self, struct_name: &str, displacement: i64) -> Option<String> {
        let decl = self.structs.get(struct_name)?;
        let offset = u64::try_from(displacement).ok()?;
        let field = decl.field_at(offset)?;
        Some(format!("{struct_name}->{}", field.field_name))
    }
}

/// Write `payload` as the one type tag `actor` has on `object`. The new
/// tag goes in first and the actor's earlier type tags on the object go
/// after, so a failure part-way leaves a tag in place. Tags that are not
/// type payloads stay. Only annotation facts are read, not the project's
/// other facts.
fn replace_tag(
    store: &mut StoreHandle,
    object: &damsel_project::ObjectId,
    payload: &str,
    actor: &str,
) -> Result<(), String> {
    put_annotation(store, object, AnnotationKind::Tag, payload, actor)
        .map_err(|e| e.to_string())?;
    let earlier: Vec<String> = store
        .facts_of_kinds(&[damsel_project::ANNOTATION_FACT_KIND])
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|fact| {
            fact.object_id.as_ref() == Some(object)
                && fact.provenance.pass == damsel_project::ANNOTATION_PASS
                && fact.provenance.analyzer_version == actor
        })
        .filter_map(|fact| fact.payload.strip_prefix("tag|name=").map(str::to_string))
        .filter(|value| {
            value != payload
                && (StructDecl::parse_payload(value).is_some()
                    || parse_bind_payload(value).is_some())
        })
        .collect();
    for value in earlier {
        remove_annotation(store, object, AnnotationKind::Tag, &value, actor)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `bind|{"reg":"fp","struct":"Frame"}` → `("fp", "Frame")`. Also reads
/// the format of earlier versions, `bind|reg=fp|struct=Frame`.
fn parse_bind_payload(payload: &str) -> Option<(String, String)> {
    let body = payload.strip_prefix("bind|")?;
    let json = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            Some((
                value.get("reg")?.as_str()?.to_string(),
                value.get("struct")?.as_str()?.to_string(),
            ))
        });
    let (register, struct_name) = match json {
        Some(pair) => pair,
        None => {
            let mut parts = body.split('|');
            (
                parts.next()?.strip_prefix("reg=")?.to_string(),
                parts.next()?.strip_prefix("struct=")?.to_string(),
            )
        }
    };
    if register.is_empty() || struct_name.is_empty() {
        return None;
    }
    Some((register, struct_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_annotations_matches_from_store() {
        use damsel_project::{
            AddressSpaceId, AnalysisProjectMeta, AnalysisSourceKind, Create, ProjectId,
            SourceRecord, TypedStore, open_store,
        };
        let dir = tempfile::tempdir().unwrap();
        let meta = AnalysisProjectMeta {
            project_id: ProjectId::new("01a183ce-ed53-743d-bec2-6451f8ed4bca"),
            name: "types".to_string(),
            analyzer_version: "0.1.0".to_string(),
        };
        let mut store = open_store(&dir.path().join("project.db"), Create::New, &meta).unwrap();
        store
            .add_source(SourceRecord {
                source_id: 0,
                kind: AnalysisSourceKind::MachOImage,
                label: Some("image".to_string()),
                content_hash: None,
                parent_source_id: None,
                address_spaces: vec![AddressSpaceId::new(damsel_project::names::IMAGE_VMADDR)],
            })
            .unwrap();
        let decl = StructDecl {
            name: "Frame".to_string(),
            fields: vec![StructField {
                offset: 0x10,
                type_name: "u64".to_string(),
                field_name: "count".to_string(),
            }],
        };
        TypeTable::declare(&mut store, &decl, "user").unwrap();
        TypeTable::bind(&mut store, "FP", "Frame", "user").unwrap();

        // The table the two annotations describe, built by hand.
        let expected = TypeTable {
            structs: BTreeMap::from([("Frame".to_string(), decl)]),
            bindings: BTreeMap::from([("fp".to_string(), "Frame".to_string())]),
        };
        let annotations = damsel_project::list_annotations(&store).unwrap();
        let from_annotations = TypeTable::from_annotations(annotations);
        assert_eq!(from_annotations.structs, expected.structs);
        assert_eq!(from_annotations.bindings, expected.bindings);
        let from_store = TypeTable::from_store(&store).unwrap();
        assert_eq!(from_store.structs, expected.structs);
        assert_eq!(from_store.bindings, expected.bindings);
    }

    #[test]
    fn struct_payload_round_trips() {
        let decl = StructDecl {
            name: "DamselState".to_string(),
            fields: vec![
                StructField {
                    offset: 0x0,
                    type_name: "u64".to_string(),
                    field_name: "count".to_string(),
                },
                StructField {
                    offset: 0x10,
                    type_name: "char*".to_string(),
                    field_name: "name".to_string(),
                },
            ],
        };
        let payload = decl.payload();
        assert_eq!(StructDecl::parse_payload(&payload).as_ref(), Some(&decl));
        assert!(StructDecl::parse_payload("rename|to=x").is_none());
    }

    #[test]
    fn bind_payloads_parse() {
        assert_eq!(
            parse_bind_payload("bind|reg=fp|struct=Frame"),
            Some(("fp".to_string(), "Frame".to_string()))
        );
        assert_eq!(parse_bind_payload("struct|Frame|0x10:u64:x"), None);
        assert_eq!(parse_bind_payload("bind|reg=|struct=Frame"), None);
    }

    #[test]
    fn field_access_renders_for_declared_offsets() {
        let mut table = TypeTable::default();
        table.structs.insert(
            "DamselState".to_string(),
            StructDecl {
                name: "DamselState".to_string(),
                fields: vec![StructField {
                    offset: 0x10,
                    type_name: "char*".to_string(),
                    field_name: "name".to_string(),
                }],
            },
        );
        assert_eq!(
            table.render_field_access("DamselState", 0x10),
            Some("DamselState->name".to_string())
        );
        assert_eq!(table.render_field_access("DamselState", 0x20), None);
        assert_eq!(table.render_field_access("Unknown", 0x10), None);
    }
}
