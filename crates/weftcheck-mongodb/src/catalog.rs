//! Collections as tables, from their `$jsonSchema` validators (ADR-012). Nothing is inferred from sample documents,
//! except the BSON type of `_id` when no validator declares it, which the source checks against every document
//! before a run reads the collection (`source::check_id_type`).

use crate::{DOCUMENT, Session, mongo_error};
use bson::{Bson, Document, doc};
use mongodb::options::{ValidationAction, ValidationLevel};
use mongodb::results::CollectionType;
use std::collections::BTreeMap;
use weftcheck_core::Result;
use weftcheck_core::model::{CanonicalType, Column, Dataset, Engine, Table};

/// The column a BSON type maps to (ADR-012's table); anything else is Opaque.
pub fn canonical(bson_type: &str) -> (CanonicalType, Option<u8>) {
    use CanonicalType as C;
    match bson_type {
        "int" => (C::Int { bits: 32 }, None),
        "long" => (C::Int { bits: 64 }, None),
        "double" => (C::Float { bits: 64 }, None),
        "decimal" => (
            C::Decimal {
                precision: None,
                scale: None,
            },
            None,
        ),
        "string" => (C::text(), None),
        "bool" => (C::Bool, None),
        "date" => (C::TimestampTz, Some(3)),
        "objectId" => (
            C::Text {
                max_chars: Some(24),
                fixed: false,
            },
            None,
        ),
        "binData" => (C::Bytes, None),
        "object" | "array" => (C::Json { binary: true }, None),
        _ => (C::Opaque, None),
    }
}

fn column(name: &str, native: &str, nullable: bool) -> Column {
    let (ty, fraction_digits) = canonical(native);
    Column {
        name: name.into(),
        ty,
        native: native.into(),
        nullable,
        default: None,
        identity: None,
        generated: false,
        sequence: None,
        unsigned: false,
        fraction_digits,
    }
}

/// The BSON types a property allows, from `bsonType` or the JSON-schema `type` keyword.
fn types(prop: &Document) -> Option<Vec<String>> {
    let names = |b: &Bson| -> Vec<String> {
        match b {
            Bson::String(s) => vec![s.clone()],
            Bson::Array(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
            _ => Vec::new(),
        }
    };
    if let Some(b) = prop.get("bsonType") {
        return Some(names(b));
    }
    let json = names(prop.get("type")?);
    Some(
        json.into_iter()
            .map(|t| match t.as_str() {
                "boolean" => "bool".into(),
                "number" => "number".into(),
                _ => t,
            })
            .collect(),
    )
}

/// A property's column: one BSON type (and optionally null) is typed; several, or none, is Opaque.
fn property(name: &str, prop: &Document, required: bool) -> Column {
    let all = types(prop).unwrap_or_default();
    let null = all.iter().any(|t| t == "null");
    let ts: Vec<&String> = all.iter().filter(|t| *t != "null").collect();
    let native = match ts.as_slice() {
        [one] if canonical(one).0 != CanonicalType::Opaque => one.to_string(),
        [] => "any".to_string(),
        many => many.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("|"),
    };
    let mut c = column(name, &native, !required || null);
    if native == "string" {
        let labels: Option<Vec<String>> = prop
            .get_array("enum")
            .ok()
            .and_then(|a| a.iter().map(|v| v.as_str().map(String::from)).collect());
        if let Some(labels) = labels {
            c.ty = CanonicalType::Enum { labels };
        } else if let Some(n) = prop.get("maxLength").and_then(int) {
            c.ty = CanonicalType::Text {
                max_chars: u32::try_from(n).ok(),
                fixed: false,
            };
        }
    }
    c
}

fn int(b: &Bson) -> Option<i64> {
    match b {
        Bson::Int32(i) => Some(i64::from(*i)),
        Bson::Int64(i) => Some(*i),
        Bson::Double(f) if f.fract() == 0.0 => Some(*f as i64),
        _ => None,
    }
}

/// The BSON type name `$type` uses for a value.
pub fn type_name(b: &Bson) -> &'static str {
    match b {
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Double(_) => "double",
        Bson::Decimal128(_) => "decimal",
        Bson::String(_) => "string",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::ObjectId(_) => "objectId",
        Bson::Binary(_) => "binData",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        _ => "other",
    }
}

/// One collection as a table: `strict` is whether it may be written to (an enforced validator declares `_id`).
pub fn table(name: &str, validator: Option<&Document>, enforced: bool, first_id: Option<&Bson>) -> Table {
    let schema = validator.and_then(|v| v.get_document("$jsonSchema").ok());
    let props = schema.and_then(|s| s.get_document("properties").ok());
    let required: Vec<&str> = schema
        .and_then(|s| s.get_array("required").ok())
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let id = props.and_then(|p| p.get_document("_id").ok());
    let mut columns = vec![match id {
        Some(p) => Column {
            nullable: false,
            ..property("_id", p, true)
        },
        // No declared type: the type of the first _id, checked against all of them before a run.
        None => column("_id", first_id.map_or("objectId", type_name), false),
    }];
    let mut has_document_property = false;
    for (k, v) in props.into_iter().flatten() {
        if k == "_id" {
            continue;
        }
        has_document_property |= k == DOCUMENT;
        let p = v.as_document().cloned().unwrap_or_default();
        columns.push(property(k, &p, required.contains(&k.as_str())));
    }
    let closed = schema.and_then(|s| s.get_bool("additionalProperties").ok()) == Some(false);
    if !closed {
        let mut rest = column(DOCUMENT, DOCUMENT, true);
        rest.ty = CanonicalType::Json { binary: true };
        if has_document_property {
            rest.name = format!("weftcheck_{DOCUMENT}");
        }
        columns.push(rest);
    }
    let id_declared = id.is_some() && columns[0].ty != CanonicalType::Opaque;
    Table {
        name: name.into(),
        columns,
        primary_key: vec!["_id".into()],
        uniques: Vec::new(),
        foreign_keys: Vec::new(),
        estimated_rows: None,
        strict: enforced && id_declared,
    }
}

pub fn discover(s: &Session, ctx: &str) -> Result<Dataset> {
    let mut tables = BTreeMap::new();
    for spec in s.db.list_collections().run().map_err(|e| mongo_error(e, ctx))? {
        let spec = spec.map_err(|e| mongo_error(e, ctx))?;
        if spec.collection_type != CollectionType::Collection
            || spec.name.starts_with("system.")
            || spec.name.starts_with("weftcheck_")
        {
            continue;
        }
        let o = &spec.options;
        // A validator's defaults are strict and error.
        let enforced = o.validator.is_some()
            && matches!(o.validation_level, None | Some(ValidationLevel::Strict))
            && matches!(o.validation_action, None | Some(ValidationAction::Error));
        let coll = s.db.collection::<Document>(&spec.name);
        let first = coll
            .find_one(doc! {})
            .sort(doc! { "_id": 1 })
            .projection(doc! { "_id": 1 })
            .run()
            .map_err(|e| mongo_error(e, ctx))?;
        let mut t = table(
            &spec.name,
            o.validator.as_ref(),
            enforced,
            first.as_ref().and_then(|d| d.get("_id")),
        );
        t.estimated_rows = coll.estimated_document_count().run().ok();
        tables.insert(spec.name.clone(), t);
    }
    Ok(Dataset {
        engine: Engine::Mongodb,
        namespace: s.db.name().to_string(),
        tables,
    })
}
