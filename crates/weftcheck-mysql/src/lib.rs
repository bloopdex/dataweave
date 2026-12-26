//! MySQL, MariaDB and TiDB adapter: `information_schema` discovery into the canonical model, source reads, destination
//! writes and the ledger.
//!
//! Values cross the wire through the binary protocol (prepared statements), so integers, floats and temporal values
//! arrive typed and exact; decimals, text and JSON arrive as their text. Every session runs with UTC and a strict
//! `sql_mode`, so the server refuses (instead of clamping, truncating or zeroing) any value it cannot store.

mod catalog;
mod destination;
mod source;

pub use destination::MysqlDestination;
pub use source::MysqlSource;

use mysql::prelude::Queryable;
use mysql::{Conn, OptsBuilder, SslOpts};
use std::time::Duration;
use weftcheck_core::model::{Bounded, CanonicalType, Dec, Engine, Value, calendar};
use weftcheck_core::spec::{Endpoint, Location, TlsMode};
use weftcheck_core::{Error, ErrorKind, Result};

/// Refuse instead of adjusting: no clamping, truncation, zero dates or silent engine substitution.
const SQL_MODE: &str = "SET SESSION sql_mode = 'STRICT_ALL_TABLES,NO_ZERO_DATE,NO_ZERO_IN_DATE,\
ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION,ONLY_FULL_GROUP_BY'";

fn connect(ep: &Endpoint) -> Result<Conn> {
    // tiberius (SQL Server) links aws-lc-rs next to ring, so rustls can no longer pick a default: pin ring.
    #[allow(deprecated)] // ring lacks post-quantum key exchange: see the shortcut in weftcheck-postgres tls.rs
    let _ = rustls::crypto::ring::default_provider().install_default();
    let Location::Server(url) = &ep.location else {
        return Err(Error::internal("MySQL adapter given a non-MySQL endpoint"));
    };
    let ssl = match ep.tls {
        TlsMode::Disable => None,
        TlsMode::Require => Some(
            SslOpts::default()
                .with_danger_accept_invalid_certs(true)
                .with_danger_skip_domain_validation(true),
        ),
        TlsMode::VerifyFull => {
            if let Some(ca) = &ep.ca_file {
                let pem = std::fs::read(ca)
                    .map_err(|e| Error::precondition(format!("cannot read ca_file {}: {e}", ca.display())))?;
                if !String::from_utf8_lossy(&pem).contains("-----BEGIN CERTIFICATE-----") {
                    return Err(Error::precondition(format!(
                        "ca_file {} contains no certificates",
                        ca.display()
                    )));
                }
            }
            Some(SslOpts::default().with_root_cert_path(ep.ca_file.clone()))
        }
    };
    let init = vec![
        "SET time_zone = '+00:00'".to_string(),
        "SET NAMES utf8mb4".to_string(),
        SQL_MODE.to_string(),
    ];
    for s in &init {
        guard(s)?;
    }
    // The password exists only in these options; it is never formatted, logged or stored.
    let opts = OptsBuilder::new()
        .ip_or_hostname(Some(url.host.clone()))
        .tcp_port(url.port)
        .user(Some(url.user.clone()))
        .pass(ep.resolve_password()?)
        .db_name(Some(url.database.clone()))
        .prefer_socket(false)
        .tcp_connect_timeout(Some(Duration::from_secs(10)))
        .ssl_opts(ssl)
        .init(init);
    Conn::new(opts).map_err(|e| my_error(e, &ep.describe()))
}

/// Starts the snapshot transaction scans read in. TiDB refuses READ ONLY transactions (a "noop function" there);
/// its transactions are snapshots either way, and Weftcheck sends only SELECT statements inside them.
pub(crate) fn start_snapshot(engine: Engine) -> &'static str {
    if engine == Engine::Tidb {
        "START TRANSACTION WITH CONSISTENT SNAPSHOT"
    } else {
        "START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY"
    }
}

/// Server error codes that mean "try again on a new connection".
const TRANSIENT: &[u16] = &[1040, 1053, 1205, 1213, 1927, 2006, 2013];

/// Maps a driver error to a typed error. Server messages that quote a row value (duplicate entry, incorrect value)
/// have every quoted literal replaced, so no row data reaches logs or reports.
fn my_error(e: mysql::Error, context: &str) -> Error {
    match e {
        mysql::Error::MySqlError(m) => {
            let kind = if TRANSIENT.contains(&m.code) {
                ErrorKind::Connection
            } else {
                ErrorKind::Database
            };
            let e = Error::new(
                kind,
                format!(
                    "{context}: {} (error {}, SQLSTATE {})",
                    redact(&m.message),
                    m.code,
                    m.state
                ),
            );
            match m.code {
                1452 => e.with_hint(
                    "a referenced parent row is not in the destination: was it filtered out, rejected, or not migrated?",
                ),
                1062 => e.with_hint("the row already exists in the destination: Weftcheck only inserts"),
                _ => e,
            }
        }
        mysql::Error::IoError(_)
        | mysql::Error::CodecError(_)
        | mysql::Error::DriverError(_)
        | mysql::Error::TlsError(_) => Error::connection(format!("{context}: {e}")),
        other => Error::database(format!("{context}: {other}")),
    }
}

/// Replaces quoted literals in a server message, except those naming a column, key, table, constraint or database.
pub(crate) fn redact(msg: &str) -> String {
    let mut out = String::new();
    let mut rest = msg;
    while let Some(start) = rest.find('\'') {
        let Some(len) = rest[start + 1..].find('\'') else {
            break;
        };
        let before = rest[..start].trim_end().to_ascii_lowercase();
        let names_object = ["column", "key", "table", "constraint", "database", "schema"]
            .iter()
            .any(|w| before.ends_with(w));
        out.push_str(&rest[..start]);
        if names_object {
            out.push_str(&rest[start..start + len + 2]);
        } else {
            out.push_str("'…'");
        }
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    out
}

pub(crate) fn ident(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}

pub(crate) fn qualified(schema: &str, table: &str) -> String {
    format!("{}.{}", ident(schema), ident(table))
}

pub(crate) use weftcheck_core::adapter::statement_guard as guard;

/// A canonical value as a statement parameter.
pub(crate) fn to_param(v: &Value) -> mysql::Value {
    use mysql::Value as M;
    let datetime = |us: i128| {
        let (days, micros) = calendar::decompose(us);
        let (y, m, d) = calendar::civil_from_days(days);
        let (h, mi, s, f) = clock(micros);
        M::Date(y as u16, m as u8, d as u8, h, mi, s, f)
    };
    match v {
        Value::Null => M::NULL,
        Value::Bool(b) => M::Int(*b as i64),
        Value::Int(i) => M::Int(*i),
        Value::Float(f) => M::Double(*f),
        Value::Bytes(b) => M::Bytes(b.clone()),
        Value::Date(Bounded::Finite(d)) => {
            let (y, m, dd) = calendar::civil_from_days(*d);
            M::Date(y as u16, m as u8, dd as u8, 0, 0, 0, 0)
        }
        Value::Timestamp(Bounded::Finite(us)) | Value::TimestampTz(Bounded::Finite(us)) => datetime(*us),
        Value::Time(us) => {
            let (h, mi, s, f) = clock(*us);
            // 24:00:00 is a valid TIME and the canonical end of day.
            if h == 24 {
                M::Time(false, 1, 0, 0, 0, 0)
            } else {
                M::Time(false, 0, h, mi, s, f)
            }
        }
        // Decimals, text, UUIDs, JSON and (unreachable after range checks) infinities travel as text.
        other => M::Bytes(other.to_text().unwrap_or_default().into_bytes()),
    }
}

fn clock(micros_of_day: i64) -> (u8, u8, u8, u32) {
    let s = micros_of_day / 1_000_000;
    (
        (s / 3600) as u8,
        (s / 60 % 60) as u8,
        (s % 60) as u8,
        (micros_of_day % 1_000_000) as u32,
    )
}

/// A result value read as the column's canonical type. `what` names the column for errors (never the value).
pub(crate) fn from_mysql(v: mysql::Value, ty: &CanonicalType, what: &dyn Fn() -> String) -> Result<Value> {
    use mysql::Value as M;
    let bad = |why: &str| Error::database(format!("cannot read {} as {ty}: {why}", what()));
    let text = |b: Vec<u8>| String::from_utf8(b).map_err(|_| bad("not valid UTF-8"));
    let micros = |y: u16, m: u8, d: u8, h: u8, mi: u8, s: u8, us: u32| -> Result<i128> {
        if m == 0 || d == 0 {
            return Err(bad("a zero date has no calendar value"));
        }
        let days = calendar::days_from_civil(i64::from(y), u32::from(m), u32::from(d));
        let secs = i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(s);
        Ok(calendar::compose(days, secs * 1_000_000 + i64::from(us)))
    };
    Ok(match (v, ty) {
        (M::NULL, _) => Value::Null,
        (M::Int(i), CanonicalType::Int { .. }) => Value::Int(i),
        (M::UInt(u), CanonicalType::Int { .. }) => Value::Int(i64::try_from(u).map_err(|_| bad("out of range"))?),
        (M::Int(i), CanonicalType::Decimal { .. }) => Value::Decimal(Dec::parse(&i.to_string()).expect("integer")),
        (M::UInt(u), CanonicalType::Decimal { .. }) => Value::Decimal(Dec::parse(&u.to_string()).expect("integer")),
        (M::Bytes(b), CanonicalType::Decimal { .. }) => {
            Value::Decimal(Dec::parse(&text(b)?).ok_or_else(|| bad("not a decimal"))?)
        }
        (M::Float(f), CanonicalType::Float { .. }) => Value::Float(f64::from(f)),
        (M::Double(f), CanonicalType::Float { .. }) => Value::Float(f),
        (M::Bytes(b), CanonicalType::Text { fixed, .. }) => {
            let t = text(b)?;
            // CHAR(n) is read without its padding already; keep the canonical rule explicit.
            Value::Text(if *fixed { t.trim_end_matches(' ').to_string() } else { t })
        }
        (M::Bytes(b), CanonicalType::Enum { .. }) => Value::Text(text(b)?),
        (M::Bytes(b), CanonicalType::Bytes) => Value::Bytes(b),
        (M::Bytes(b), CanonicalType::Uuid) => {
            Value::Uuid(weftcheck_core::model::value::parse_uuid(&text(b)?).ok_or_else(|| bad("not a UUID"))?)
        }
        (M::Bytes(b), CanonicalType::Json { .. }) => {
            Value::Json(serde_json::from_str(&text(b)?).map_err(|_| bad("not valid JSON"))?)
        }
        (M::Date(y, m, d, 0, 0, 0, 0), CanonicalType::Date) => {
            if m == 0 || d == 0 {
                return Err(bad("a zero date has no calendar value"));
            }
            Value::Date(Bounded::Finite(calendar::days_from_civil(
                i64::from(y),
                u32::from(m),
                u32::from(d),
            )))
        }
        (M::Date(y, m, d, h, mi, s, us), CanonicalType::Timestamp) => {
            Value::Timestamp(Bounded::Finite(micros(y, m, d, h, mi, s, us)?))
        }
        (M::Date(y, m, d, h, mi, s, us), CanonicalType::TimestampTz) => {
            Value::TimestampTz(Bounded::Finite(micros(y, m, d, h, mi, s, us)?))
        }
        (M::Time(neg, days, h, mi, s, us), CanonicalType::Time) => {
            let total = (i64::from(days) * 24 + i64::from(h)) * 3600 + i64::from(mi) * 60 + i64::from(s);
            let v = total * 1_000_000 + i64::from(us);
            if neg || v > 86_400_000_000 {
                return Err(bad("a TIME outside 00:00:00–24:00:00 is a duration, not a time of day"));
            }
            Value::Time(v)
        }
        (M::Int(i), CanonicalType::Opaque) => Value::Text(i.to_string()),
        (M::UInt(u), CanonicalType::Opaque) => Value::Text(u.to_string()),
        (M::Bytes(b), CanonicalType::Opaque) => match String::from_utf8(b) {
            Ok(t) => Value::Text(t),
            Err(e) => Value::Text(format!("\\x{}", weftcheck_core::adapter::hex(e.as_bytes()))),
        },
        (M::Float(f), CanonicalType::Opaque) => Value::Text(f.to_string()),
        (M::Double(f), CanonicalType::Opaque) => Value::Text(f.to_string()),
        (M::Date(y, m, d, h, mi, s, us), CanonicalType::Opaque) => {
            Value::Text(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{us:06}"))
        }
        (other, _) => return Err(bad(&format!("unexpected wire value of kind {}", wire_kind(&other)))),
    })
}

/// The kind of a wire value, for messages that must not show the value.
fn wire_kind(v: &mysql::Value) -> &'static str {
    match v {
        mysql::Value::NULL => "NULL",
        mysql::Value::Bytes(_) => "bytes",
        mysql::Value::Int(_) => "int",
        mysql::Value::UInt(_) => "uint",
        mysql::Value::Float(_) => "float",
        mysql::Value::Double(_) => "double",
        mysql::Value::Date(..) => "date",
        mysql::Value::Time(..) => "time",
    }
}

/// A query's single scalar, typed by what the server sent.
pub(crate) fn scalar(conn: &mut Conn, sql: &str, ctx: &str) -> Result<Value> {
    let q = invariant_sql(sql)?;
    let rows: Vec<mysql::Row> = conn.exec(q.as_str(), ()).map_err(|e| my_error(e, ctx))?;
    if rows.len() != 1 {
        return Err(Error::precondition(format!(
            "an invariant query must return one row, it returned {}",
            rows.len()
        )));
    }
    let row = &rows[0];
    if row.len() != 1 {
        return Err(Error::precondition("an invariant query must return one column"));
    }
    let decimal = matches!(
        row.columns_ref()[0].column_type(),
        mysql::consts::ColumnType::MYSQL_TYPE_NEWDECIMAL | mysql::consts::ColumnType::MYSQL_TYPE_DECIMAL
    );
    Ok(match row.as_ref(0).cloned().unwrap_or(mysql::Value::NULL) {
        mysql::Value::NULL => Value::Null,
        mysql::Value::Int(i) => Value::Int(i),
        mysql::Value::UInt(u) => i64::try_from(u)
            .map(Value::Int)
            .unwrap_or_else(|_| Value::Decimal(Dec::parse(&u.to_string()).expect("integer"))),
        mysql::Value::Float(f) => Value::Float(f64::from(f)),
        mysql::Value::Double(f) => Value::Float(f),
        mysql::Value::Bytes(b) => {
            let t = String::from_utf8_lossy(&b).into_owned();
            if decimal {
                Dec::parse(&t).map(Value::Decimal).unwrap_or(Value::Text(t))
            } else {
                Value::Text(t)
            }
        }
        other => from_mysql(other, &CanonicalType::Opaque, &|| "invariant result".into())?,
    })
}

/// A user-supplied invariant query: one SELECT (or WITH … SELECT) statement.
pub(crate) fn invariant_sql(sql: &str) -> Result<String> {
    let q = sql.trim().trim_end_matches(';').trim_end();
    let head = q.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
    if !matches!(head.as_str(), "SELECT" | "WITH") || q.contains(';') {
        return Err(Error::precondition(
            "an invariant query must be a single SELECT statement",
        ));
    }
    Ok(q.to_string())
}

/// The engine the connected server is, from its version string.
pub(crate) fn server_engine(conn: &mut Conn, ctx: &str) -> Result<Engine> {
    let v: Option<String> = conn.query_first("SELECT VERSION()").map_err(|e| my_error(e, ctx))?;
    let v = v.unwrap_or_default().to_ascii_lowercase();
    Ok(if v.contains("mariadb") {
        Engine::Mariadb
    } else if v.contains("tidb") {
        Engine::Tidb
    } else {
        Engine::Mysql
    })
}

#[cfg(test)]
mod tests;
