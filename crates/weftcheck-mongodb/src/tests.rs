//! Unit tests of the BSON codec and the validator mapping (the integration tests need a server: tests/mongodb.rs).

use crate::catalog::table;
use crate::{decode, encode, from_json, redact, to_json};
use bson::{Bson, doc};
use weftcheck_core::model::value::parse_json;
use weftcheck_core::model::{CanonicalType, Value};

fn json(s: &str) -> serde_json::Value {
    parse_json(s).unwrap()
}

#[test]
fn json_and_bson_map_one_to_one() {
    // Every BSON number type survives Json and back, and plain JSON numbers keep their meaning.
    let d = doc! {
        "i": 5_i32, "small_long": 5_i64, "long": 5_000_000_000_i64, "dbl": 1.5, "whole": 2.0, "neg0": -0.0,
        "inf": f64::INFINITY, "dec": bson::Decimal128::from_bytes([0; 16]), "s": "x", "b": true, "n": Bson::Null,
        "date": bson::DateTime::from_millis(-1), "oid": bson::oid::ObjectId::from_bytes([1; 12]),
        "arr": [1_i32, { "k": 0.25 }],
    };
    let j = to_json(&Bson::Document(d.clone()));
    assert_eq!(j["i"], json("5"));
    assert_eq!(
        j["small_long"],
        json(r#"{"$numberLong": "5"}"#),
        "a small long stays a long"
    );
    assert_eq!(j["long"], json("5000000000"));
    assert_eq!(j["dbl"], json("1.5"));
    assert_eq!(
        j["whole"],
        json(r#"{"$numberDouble": "2.0"}"#),
        "an integral double stays a double"
    );
    assert_eq!(from_json(&j).unwrap(), Bson::Document(d));

    // Relational JSON: integers by size, other numbers as doubles.
    let b = from_json(&json(r#"{"a": 1, "b": 3000000000, "c": 0.1, "d": [true, null, "s"]}"#)).unwrap();
    assert_eq!(
        b,
        Bson::Document(doc! { "a": 1_i32, "b": 3_000_000_000_i64, "c": 0.1, "d": [true, Bson::Null, "s"] })
    );
    assert!(from_json(&json("2.0")).is_ok(), "2.0 is the integer 2");

    // What would not read back as written is refused.
    assert!(
        from_json(&json("0.10000000000000000555")).is_err(),
        "a double cannot hold it"
    );
    assert!(from_json(&json("18446744073709551616")).is_err(), "beyond 64 bits");
    assert!(
        from_json(&json(r#"{"$numberLong": "3000000000"}"#)).is_err(),
        "reads back as a plain number"
    );
    assert!(
        from_json(&json(r#"{"$numberInt": "3"}"#)).is_err(),
        "reads back as a plain number"
    );
    assert!(from_json(&json(r#"{"$numberDecimal": "0.10000000000000000555"}"#)).is_ok());
}

#[test]
fn columns_come_from_the_validator() {
    let validator = doc! { "$jsonSchema": {
        "bsonType": "object",
        "required": ["_id", "email", "created"],
        "properties": {
            "_id": { "bsonType": "int" },
            "email": { "bsonType": "string", "maxLength": 100 },
            "status": { "bsonType": ["string", "null"], "enum": ["new", "paid"] },
            "created": { "bsonType": "date" },
            "tags": { "bsonType": "array" },
            "mixed": { "bsonType": ["int", "string"] },
            "free": {},
        },
    }};
    let t = table("c", Some(&validator), true, None);
    let col = |n: &str| t.column(n).unwrap();
    assert!(t.strict);
    assert_eq!(t.primary_key, ["_id"]);
    assert_eq!(col("_id").ty, CanonicalType::Int { bits: 32 });
    assert!(!col("_id").nullable);
    assert_eq!(
        col("email").ty,
        CanonicalType::Text {
            max_chars: Some(100),
            fixed: false
        }
    );
    assert!(!col("email").nullable);
    assert!(matches!(&col("status").ty, CanonicalType::Enum { labels } if labels == &["new", "paid"]));
    assert!(col("status").nullable);
    assert_eq!(col("created").ty, CanonicalType::TimestampTz);
    assert_eq!(col("created").fraction_digits, Some(3));
    assert_eq!(col("tags").ty, CanonicalType::Json { binary: true });
    assert_eq!(col("mixed").ty, CanonicalType::Opaque);
    assert_eq!(col("free").ty, CanonicalType::Opaque);
    assert_eq!(
        col("document").ty,
        CanonicalType::Json { binary: true },
        "open validators carry the rest"
    );

    // Closed: no `document`; a validator that is not enforced, or does not declare _id, is not writable.
    let mut closed = validator.clone();
    closed
        .get_document_mut("$jsonSchema")
        .unwrap()
        .insert("additionalProperties", false);
    assert!(table("c", Some(&closed), true, None).column("document").is_none());
    assert!(!table("c", Some(&validator), false, None).strict);
    let no_id = table(
        "c",
        Some(&doc! { "$jsonSchema": { "properties": { "a": { "bsonType": "int" } } } }),
        true,
        None,
    );
    assert!(!no_id.strict);

    // No validator: `_id` typed as the first document's, everything else in `document`.
    let bare = table("c", None, false, Some(&Bson::String("k".into())));
    let names: Vec<&str> = bare.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["_id", "document"]);
    assert_eq!(bare.columns[0].native, "string");
}

#[test]
fn values_cross_by_bson_type_and_mismatches_are_errors_without_the_value() {
    let t = table(
        "c",
        Some(&doc! { "$jsonSchema": { "properties": {
            "_id": { "bsonType": "objectId" }, "n": { "bsonType": "long" }, "d": { "bsonType": "decimal" },
            "at": { "bsonType": "date" }, "b": { "bsonType": "binData" },
        } } }),
        true,
        None,
    );
    let col = |n: &str| t.column(n).unwrap();
    let what = || "c.x".to_string();
    let roundtrip = |name: &str, v: Value| {
        let b = encode(&v, col(name)).unwrap().unwrap();
        assert_eq!(decode(Some(&b), col(name), &what).unwrap(), v, "{name}");
    };
    roundtrip("_id", Value::Text("65a1b2c3d4e5f60718293a4b".into()));
    roundtrip("n", Value::Int(-7));
    roundtrip("d", Value::Decimal(weftcheck_core::model::Dec::parse("1.50").unwrap()));
    roundtrip("d", Value::Decimal(weftcheck_core::model::Dec::NaN));
    roundtrip(
        "at",
        Value::TimestampTz(weftcheck_core::model::Bounded::Finite(-62_135_596_800_000_000)),
    );
    roundtrip("b", Value::Bytes(vec![0, 255]));
    assert_eq!(encode(&Value::Null, col("n")).unwrap(), None, "NULL is an absent field");
    assert_eq!(decode(None, col("n"), &what).unwrap(), Value::Null);

    let e = decode(Some(&Bson::String("secret-value".into())), col("n"), &what).unwrap_err();
    assert!(
        e.message.contains("c.x") && !e.message.contains("secret-value"),
        "{}",
        e.message
    );
    let uuid = Bson::Binary(bson::Binary {
        subtype: bson::spec::BinarySubtype::Uuid,
        bytes: vec![0; 16],
    });
    assert!(
        decode(Some(&uuid), col("b"), &what).is_err(),
        "only subtype 0 is plain bytes"
    );
}

#[test]
fn server_messages_lose_document_values() {
    let m = redact("E11000 duplicate key error collection: db.c index: _id_ dup key: { _id: \"secret\" }");
    assert_eq!(m, "E11000 duplicate key error collection: db.c index: _id_");
    let v = redact("Document failed validation: { failingDocumentId: \"secret\", details: {} }");
    assert_eq!(v, "Document failed validation");
}

#[test]
fn json_fields_keep_their_bson_type() {
    let t = table(
        "c",
        Some(&doc! { "$jsonSchema": { "properties": {
            "_id": { "bsonType": "int" }, "o": { "bsonType": "object" }, "a": { "bsonType": "array" },
        } } }),
        true,
        None,
    );
    let j = |s: &str| Value::Json(json(s));
    assert!(encode(&j(r#"{"k": 1}"#), t.column("o").unwrap()).is_ok());
    // A JSON object that is an Extended JSON wrapper is a long, not an object.
    assert!(encode(&j(r#"{"$numberLong": "5"}"#), t.column("o").unwrap()).is_err());
    assert!(encode(&j("[1]"), t.column("a").unwrap()).is_ok());
    assert!(encode(&j(r#"{"k": 1}"#), t.column("a").unwrap()).is_err());
}
