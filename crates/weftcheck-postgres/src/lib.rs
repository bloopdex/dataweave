//! PostgreSQL adapter: catalog discovery into the canonical model, source reads, destination writes and the ledger.
//!
//! Values cross the wire as text in both directions (`::text` out, `$n::text[]` + casts in), under fixed session
//! settings, so every conversion happens in exactly one place: the canonical model's text forms.

mod catalog;
mod destination;
mod source;

pub use destination::PgDestination;
pub use source::PgSource;

use postgres::{Client, Config, NoTls, config::SslMode};
use std::time::Duration;
use weftcheck_core::model::{Bounded, Value, calendar};
use weftcheck_core::spec::{Endpoint, Location, TlsMode};
use weftcheck_core::{Error, ErrorKind, Result};

/// Settings that fix the text forms Weftcheck reads and writes.
const SESSION: &str = "SET TimeZone = 'UTC'; SET DateStyle = 'ISO, YMD'; SET IntervalStyle = 'postgres'; \
                       SET extra_float_digits = 1; SET bytea_output = 'hex'";

fn connect(ep: &Endpoint, read_only: bool) -> Result<Client> {
    let Location::Postgres(url) = &ep.location else {
        return Err(Error::internal("PostgreSQL adapter given a non-PostgreSQL endpoint"));
    };
    let mut cfg = Config::new();
    cfg.host(&url.host)
        .port(url.port)
        .user(&url.user)
        .dbname(&url.database)
        .application_name("weftcheck")
        .connect_timeout(Duration::from_secs(10));
    if let Some(var) = &ep.password_env {
        // The password exists only in this Config; it is never formatted, logged or stored.
        let pw =
            std::env::var(var).map_err(|_| Error::precondition(format!("environment variable {var} is not set")))?;
        cfg.password(pw);
    }
    match ep.tls {
        TlsMode::Disable => {
            cfg.ssl_mode(SslMode::Disable);
        }
        // shortcut: TLS is not wired in the MVP; refusing is the safe failure. Phase 6 adds rustls with verify-full.
        TlsMode::Require | TlsMode::VerifyFull => {
            return Err(Error::precondition(format!(
                "{}: TLS connections are not supported by this build yet",
                ep.describe()
            ))
            .with_hint(
                "for a local database use a loopback host, or set tls = \"disable\" only on a trusted network",
            ));
        }
    }
    let mut client = cfg.connect(NoTls).map_err(|e| pg_error(e, &ep.describe()))?;
    let mut setup = SESSION.to_string();
    if read_only {
        setup.push_str("; SET default_transaction_read_only = on");
    }
    client.batch_execute(&setup).map_err(|e| pg_error(e, &ep.describe()))?;
    Ok(client)
}

/// Maps a driver error to a typed error. Connection-class failures are transient (retried by the executor).
/// The message names the endpoint by its redacted description and never includes the error's DETAIL, which can
/// quote row values.
fn pg_error(e: postgres::Error, context: &str) -> Error {
    if let Some(db) = e.as_db_error() {
        let code = db.code().code();
        let transient =
            code.starts_with("08") || matches!(code, "40001" | "40P01" | "53300" | "57P01" | "57P02" | "57P03");
        let kind = if transient {
            ErrorKind::Connection
        } else {
            ErrorKind::Database
        };
        let e = Error::new(kind, format!("{context}: {} (SQLSTATE {code})", db.message()));
        return match code {
            "23503" => e.with_hint(
                "a referenced parent row is not in the destination: was it filtered out, rejected, or not migrated?",
            ),
            "23505" => e.with_hint("the row already exists in the destination: Weftcheck only inserts"),
            _ => e,
        };
    }
    if e.is_closed() || std::error::Error::source(&e).is_some_and(|s| s.is::<std::io::Error>()) {
        return Error::connection(format!("{context}: connection lost: {e}"));
    }
    Error::connection(format!("{context}: {e}"))
}

pub(crate) fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

pub(crate) fn qualified(schema: &str, table: &str) -> String {
    format!("{}.{}", ident(schema), ident(table))
}

/// PostgreSQL input text of a canonical value; `None` for NULL.
pub(crate) fn pg_text(v: &Value) -> Option<String> {
    let bounded = |b: &Bounded<i128>, tz: bool| match b {
        Bounded::Finite(us) => calendar::format_timestamp_pg(*us, tz),
        Bounded::Infinity => "infinity".into(),
        Bounded::NegInfinity => "-infinity".into(),
    };
    Some(match v {
        Value::Null => return None,
        Value::Date(Bounded::Finite(d)) => calendar::format_date_pg(*d),
        Value::Timestamp(b) => bounded(b, false),
        Value::TimestampTz(b) => bounded(b, true),
        other => other.to_text()?,
    })
}

/// Allows only the statement kinds the destination adapter may issue (ADR-008): reads, inserts, the ledger's
/// `CREATE … IF NOT EXISTS`, session settings and transaction control. Everything sent to the destination passes it.
pub(crate) fn guard(sql: &str) -> Result<()> {
    const ALLOWED: &[&str] = &[
        "SELECT ",
        "INSERT INTO ",
        "CREATE SCHEMA IF NOT EXISTS ",
        "CREATE TABLE IF NOT EXISTS ",
        "SET ",
        "START TRANSACTION",
        "COMMIT",
        "ROLLBACK",
    ];
    let head = sql.trim_start();
    if ALLOWED
        .iter()
        .any(|p| head.len() >= p.len() && head[..p.len()].eq_ignore_ascii_case(p))
    {
        Ok(())
    } else {
        Err(Error::internal(format!(
            "statement guard refused a destination statement starting {:?}",
            head.chars().take(30).collect::<String>()
        )))
    }
}

/// A user-supplied invariant query: one SELECT (or WITH … SELECT) statement, run in a read-only transaction.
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

#[cfg(test)]
mod tests;
