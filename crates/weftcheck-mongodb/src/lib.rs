//! MongoDB source and destination (ADR-012).
//!
//! A database is a schema and a collection a table; the columns come from the collection's `$jsonSchema` validator
//! (`catalog`). Values cross between BSON and the canonical model here, by the column's BSON type (`native`). Json
//! values use one form in both directions (`to_json`, `from_json`), so what is written reads back unchanged and
//! verification compares like with like.

mod catalog;
mod destination;
mod source;
#[cfg(test)]
mod tests;

pub use destination::MongoDestination;
pub use source::MongoSource;

use bson::spec::BinarySubtype;
use bson::{Binary, Bson, DateTime, Decimal128, Document, doc, oid::ObjectId};
use mongodb::options::{ClientOptions, Credential, ServerAddress, Tls, TlsOptions};
use mongodb::sync::{Client, Database};
use std::str::FromStr;
use std::time::Duration;
use weftcheck_core::model::{Bounded, CanonicalType, Column, Dec, Value};
use weftcheck_core::spec::{Endpoint, Location, TlsMode};
use weftcheck_core::{Error, ErrorKind, Result};

/// The Json column holding the fields that are neither `_id` nor typed columns.
pub const DOCUMENT: &str = "document";

pub(crate) struct Session {
    pub client: Client,
    pub db: Database,
}

pub(crate) fn connect(ep: &Endpoint) -> Result<Session> {
    let Location::Server(url) = &ep.location else {
        return Err(Error::internal("MongoDB adapter given a non-server endpoint"));
    };
    let ctx = ep.describe();
    let tls = match ep.tls {
        TlsMode::Disable => Tls::Disabled,
        // Encrypted, certificate not verified: no plaintext fallback.
        TlsMode::Require => Tls::Enabled(TlsOptions::builder().allow_invalid_certificates(true).build()),
        TlsMode::VerifyFull => {
            if let Some(ca) = &ep.ca_file {
                let pem = std::fs::read_to_string(ca)
                    .map_err(|e| Error::precondition(format!("cannot read ca_file {}: {e}", ca.display())))?;
                if !pem.contains("-----BEGIN CERTIFICATE-----") {
                    return Err(Error::precondition(format!(
                        "ca_file {} contains no certificates",
                        ca.display()
                    )));
                }
            }
            Tls::Enabled(TlsOptions::builder().ca_file_path(ep.ca_file.clone()).build())
        }
    };
    // The password exists only in this Credential; it is never formatted, logged or stored.
    let credential = Credential::builder()
        .username(url.user.clone())
        .password(ep.resolve_password()?)
        .source(url.database.clone())
        .build();
    let options = ClientOptions::builder()
        .hosts(vec![ServerAddress::Tcp {
            host: url.host.clone(),
            port: Some(url.port),
        }])
        .credential(credential)
        .tls(tls)
        .app_name("weftcheck".to_string())
        .connect_timeout(Duration::from_secs(10))
        .server_selection_timeout(Duration::from_secs(10))
        .build();
    let client = Client::with_options(options).map_err(|e| mongo_error(e, &ctx))?;
    let db = client.database(&url.database);
    // Authenticates and checks the topology: transactions and snapshot reads need a replica set or mongos.
    let hello = db
        .run_command(doc! { "hello": 1 })
        .run()
        .map_err(|e| mongo_error(e, &ctx))?;
    if !hello.contains_key("setName") && hello.get_str("msg").ok() != Some("isdbgrid") {
        return Err(Error::precondition(format!(
            "{ctx}: a standalone MongoDB server cannot run transactions or snapshot reads"
        ))
        .with_hint("use a replica set (a single node works: start mongod with --replSet and run rs.initiate()) or a sharded cluster"));
    }
    Ok(Session { client, db })
}

impl Session {
    /// The server's clock, for ledger timestamps (one clock for every process that writes the ledger).
    pub fn now(&self, ctx: &str) -> Result<DateTime> {
        let hello = self
            .db
            .run_command(doc! { "hello": 1 })
            .run()
            .map_err(|e| mongo_error(e, ctx))?;
        hello
            .get_datetime("localTime")
            .copied()
            .map_err(|_| Error::database(format!("{ctx}: hello returned no localTime")))
    }
}

/// Server error codes that are worth one retry after reconnecting.
const TRANSIENT: &[i32] = &[6, 7, 89, 91, 189, 262, 9001, 10107, 11600, 11602, 13435, 13436];

/// A driver error as a Weftcheck error. Server messages are shortened to what does not echo document values: a
/// duplicate key error names the index, never the key.
pub(crate) fn mongo_error(e: mongodb::error::Error, ctx: &str) -> Error {
    use mongodb::error::{ErrorKind as K, TRANSIENT_TRANSACTION_ERROR, WriteFailure};
    let transient = e.contains_label(TRANSIENT_TRANSACTION_ERROR);
    let (code, msg) = match &*e.kind {
        K::Command(c) => (Some(c.code), format!("{} ({})", redact(&c.message), c.code_name)),
        K::Write(WriteFailure::WriteError(w)) => (Some(w.code), redact(&w.message)),
        K::Write(WriteFailure::WriteConcernError(w)) => (Some(w.code), redact(&w.message)),
        K::InsertMany(m) => match m.write_errors.as_ref().and_then(|w| w.first()) {
            Some(w) => (Some(w.code), redact(&w.message)),
            None => (None, "write concern failed".into()),
        },
        K::Authentication { .. } => {
            return Error::connection(format!("{ctx}: authentication failed")).with_hint(
                "check the user, the password (password_env), and that the user exists in the URL's database",
            );
        }
        K::ServerSelection { .. } | K::Io(_) | K::ConnectionPoolCleared { .. } => {
            return Error::connection(format!("{ctx}: cannot reach the server: {}", redact(&e.to_string())));
        }
        K::InvalidTlsConfig { message, .. } => return Error::precondition(format!("{ctx}: TLS: {message}")),
        _ => (None, redact(&e.to_string())),
    };
    let kind = if transient || code.is_some_and(|c| TRANSIENT.contains(&c)) {
        ErrorKind::Connection
    } else {
        ErrorKind::Database
    };
    let err = Error::new(kind, format!("{ctx}: {msg}"));
    match code {
        Some(11000) => err.with_hint("the destination already has a document with this key"),
        Some(121) => err.with_hint(
            "the collection's validator refused a document: a rule beyond bsonType, required, enum and maxLength \
             (such as minimum or pattern) does not hold for a row of this batch",
        ),
        Some(13) => err.with_hint("the user lacks a privilege: see docs/connectors/mongodb.md for the roles"),
        Some(246) => err.with_hint(
            "the snapshot is older than the server keeps (minSnapshotHistoryWindowInSeconds): verify in smaller \
             parts or raise that window",
        ),
        _ => err,
    }
}

/// Cuts a server message before any part that quotes document values.
pub(crate) fn redact(msg: &str) -> String {
    let mut m = msg.to_string();
    for marker in ["dup key:", "Document failed validation", "errInfo", "failingDocumentId"] {
        if let Some(i) = m.find(marker) {
            m.truncate(
                i + if marker == "Document failed validation" {
                    marker.len()
                } else {
                    0
                },
            );
            m = m.trim_end().trim_end_matches(':').to_string();
        }
    }
    m
}

/// A Json value as Weftcheck reads it from BSON: canonical Extended JSON v2, except that numbers JSON can carry
/// without ambiguity are plain: int32, int64 outside the int32 range, and finite non-integral doubles. The mapping
/// is one-to-one, so `from_json` restores the exact BSON types (ADR-012).
pub fn to_json(b: &Bson) -> serde_json::Value {
    use serde_json::Value as J;
    match b {
        Bson::Int32(i) => J::from(*i),
        Bson::Int64(i) if i32::try_from(*i).is_err() => J::from(*i),
        Bson::Double(f) if f.is_finite() && f.fract() != 0.0 => {
            serde_json::from_str(&f.to_string()).unwrap_or_else(|_| b.clone().into_canonical_extjson())
        }
        Bson::String(s) => J::String(s.clone()),
        Bson::Boolean(v) => J::Bool(*v),
        Bson::Null => J::Null,
        Bson::Array(a) => J::Array(a.iter().map(to_json).collect()),
        Bson::Document(d) => J::Object(d.iter().map(|(k, v)| (k.clone(), to_json(v))).collect()),
        other => other.clone().into_canonical_extjson(),
    }
}

/// The BSON a Json value is written as: the inverse of `to_json`. A value that would not read back as written
/// (a number no BSON type holds exactly, a non-canonical wrapper) is refused.
pub fn from_json(j: &serde_json::Value) -> std::result::Result<Bson, String> {
    let b = json_to_bson(j)?;
    if Value::Json(to_json(&b)) != Value::Json(j.clone()) {
        return Err(
            "this JSON would not read back from MongoDB as written: write numbers as plain JSON or as \
             {\"$numberDecimal\": \"…\"}, and Extended JSON wrappers in canonical form"
                .into(),
        );
    }
    Ok(b)
}

fn json_to_bson(j: &serde_json::Value) -> std::result::Result<Bson, String> {
    use serde_json::Value as J;
    Ok(match j {
        J::Null => Bson::Null,
        J::Bool(v) => Bson::Boolean(*v),
        J::String(s) => Bson::String(s.clone()),
        J::Number(n) => {
            let s = n.to_string();
            let d = bigdecimal::BigDecimal::from_str(&s).map_err(|_| format!("{s} is not a number"))?;
            if d.is_integer() {
                let i = i64::try_from(d.with_scale(0).into_bigint_and_exponent().0)
                    .map_err(|_| "a JSON integer beyond 64 bits has no BSON type".to_string())?;
                i32::try_from(i).map_or(Bson::Int64(i), Bson::Int32)
            } else {
                Bson::Double(s.parse::<f64>().map_err(|_| format!("{s} is not a double"))?)
            }
        }
        J::Array(a) => Bson::Array(a.iter().map(json_to_bson).collect::<std::result::Result<_, _>>()?),
        // Extended JSON wrappers ({"$numberLong": …}, {"$date": …}, …): bson's own parser.
        J::Object(o) if o.keys().any(|k| k.starts_with('$')) => {
            Bson::try_from(j.clone()).map_err(|_| "an Extended JSON value bson cannot parse".to_string())?
        }
        J::Object(o) => {
            let mut d = Document::new();
            for (k, v) in o {
                d.insert(k.clone(), json_to_bson(v)?);
            }
            Bson::Document(d)
        }
    })
}

/// One field of a document as the canonical value of its column; `what` names it in errors (never the value).
pub(crate) fn decode(b: Option<&Bson>, c: &Column, what: &dyn Fn() -> String) -> Result<Value> {
    let Some(b) = b.filter(|b| !matches!(b, Bson::Null)) else {
        return Ok(Value::Null);
    };
    if c.ty == CanonicalType::Opaque {
        return Ok(Value::Text(to_json(b).to_string()));
    }
    Ok(match (c.native.as_str(), b) {
        ("int", Bson::Int32(i)) => Value::Int(i64::from(*i)),
        ("long", Bson::Int64(i)) => Value::Int(*i),
        ("double", Bson::Double(f)) => Value::Float(*f),
        ("decimal", Bson::Decimal128(d)) => {
            let s = d.to_string();
            let dec = match s.trim_start_matches('-') {
                "NaN" => Some(Dec::NaN),
                "Infinity" if s.starts_with('-') => Some(Dec::NegInfinity),
                "Infinity" => Some(Dec::Infinity),
                _ => bigdecimal::BigDecimal::from_str(&s).ok().map(Dec::Finite),
            };
            Value::Decimal(dec.ok_or_else(|| Error::database(format!("{}: unreadable decimal128", what())))?)
        }
        ("string", Bson::String(s)) => Value::Text(s.clone()),
        ("bool", Bson::Boolean(v)) => Value::Bool(*v),
        ("date", Bson::DateTime(d)) => Value::TimestampTz(Bounded::Finite(i128::from(d.timestamp_millis()) * 1000)),
        ("objectId", Bson::ObjectId(o)) => Value::Text(o.to_hex()),
        ("binData", Bson::Binary(bin)) if bin.subtype == BinarySubtype::Generic => Value::Bytes(bin.bytes.clone()),
        ("object", v @ Bson::Document(_)) | ("array", v @ Bson::Array(_)) => Value::Json(to_json(v)),
        (native, other) => {
            return Err(Error::database(format!(
                "{}: a BSON {:?} where the validator declares {native}",
                what(),
                other.element_type()
            ))
            .with_hint("fix the document or the collection's validator; binData columns take subtype 0 only"));
        }
    })
}

/// A canonical value as the BSON of its column; `None` leaves the field out (NULL is an absent field).
pub(crate) fn encode(v: &Value, c: &Column) -> std::result::Result<Option<Bson>, String> {
    if v.is_null() {
        return Ok(None);
    }
    if c.ty == CanonicalType::Opaque {
        let Value::Text(s) = v else {
            return Err(format!(
                "an unmodelled field takes Extended JSON text, not {}",
                v.type_name()
            ));
        };
        let j = weftcheck_core::model::value::parse_json(s).ok_or("the text is not JSON")?;
        return from_json(&j).map(Some);
    }
    Ok(Some(match (c.native.as_str(), v) {
        ("int", Value::Int(i)) => Bson::Int32(i32::try_from(*i).map_err(|_| "out of int32 range")?),
        ("long", Value::Int(i)) => Bson::Int64(*i),
        ("double", Value::Float(f)) => Bson::Double(*f),
        ("decimal", Value::Decimal(d)) => {
            let s = match d {
                Dec::NaN => "NaN".to_string(),
                Dec::Infinity => "Infinity".to_string(),
                Dec::NegInfinity => "-Infinity".to_string(),
                Dec::Finite(f) => f.to_string(),
            };
            Bson::Decimal128(Decimal128::from_str(&s).map_err(|_| "decimal128 cannot hold this value exactly")?)
        }
        ("string", Value::Text(s)) => Bson::String(s.clone()),
        ("bool", Value::Bool(b)) => Bson::Boolean(*b),
        ("date", Value::TimestampTz(Bounded::Finite(us))) => {
            let ms = i64::try_from(us.div_euclid(1000)).map_err(|_| "outside BSON's date range")?;
            Bson::DateTime(DateTime::from_millis(ms))
        }
        ("objectId", Value::Text(s)) => Bson::ObjectId(ObjectId::parse_str(s).map_err(|_| "not an ObjectId")?),
        ("binData", Value::Bytes(b)) => Bson::Binary(Binary {
            subtype: BinarySubtype::Generic,
            bytes: b.clone(),
        }),
        (native @ ("object" | "array" | DOCUMENT), Value::Json(j)) => match (native, from_json(j)?) {
            ("object" | DOCUMENT, b @ Bson::Document(_)) | ("array", b @ Bson::Array(_)) => b,
            (native, b) => {
                return Err(format!(
                    "Extended JSON for a BSON {:?}, not an {native}",
                    b.element_type()
                ));
            }
        },
        (native, v) => return Err(format!("internal: a {} value for BSON {native}", v.type_name())),
    }))
}
