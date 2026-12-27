//! PostgreSQL adapter: catalog discovery into the canonical model, source reads, destination writes and the ledger.
//!
//! Values cross the wire as text in both directions (`::text` out, `$n::text[]` + casts in), under fixed session
//! settings, so every conversion happens in exactly one place: the canonical model's text forms.

mod catalog;
mod destination;
mod identity;
mod source;
mod tls;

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
    let Location::Server(url) = &ep.location else {
        return Err(Error::internal("PostgreSQL adapter given a non-PostgreSQL endpoint"));
    };
    let mut cfg = Config::new();
    cfg.host(&url.host)
        .port(url.port)
        .user(&url.user)
        .dbname(&url.database)
        .application_name("weftcheck")
        .connect_timeout(Duration::from_secs(10));
    // The password exists only in this Config; it is never formatted, logged or stored.
    if let Some(pw) = ep.resolve_password()? {
        cfg.password(pw);
    }
    let mut client = match ep.tls {
        TlsMode::Disable => cfg.ssl_mode(SslMode::Disable).connect(NoTls),
        TlsMode::Require | TlsMode::VerifyFull => {
            let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls::client_config(ep)?);
            cfg.ssl_mode(SslMode::Require).connect(tls)
        }
    }
    .map_err(|e| pg_error(e, &ep.describe()))?;
    // Identified before anything else is sent: every engine-specific branch after this relies on it.
    let signals = identity::read(&mut client).map_err(|e| pg_error(e, &ep.describe()))?;
    identity::check(ep.engine, &identity::identify(&signals), &ep.describe())?;
    let mut setup = SESSION.to_string();
    if read_only {
        setup.push_str("; SET default_transaction_read_only = on");
    }
    if ep.engine == weftcheck_core::model::Engine::Yugabyte {
        // A server without advisory locks can be told to accept the calls silently; the run lock must not be.
        setup.push_str(
            "; SELECT set_config(name, 'off', false) FROM pg_settings \
             WHERE name = 'yb_silence_advisory_locks_not_supported_error'",
        );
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
    // The driver's Display omits the cause (e.g. which certificate check failed); append the source chain.
    let mut msg = e.to_string();
    let mut cause = std::error::Error::source(&e);
    while let Some(c) = cause {
        msg.push_str(&format!(": {c}"));
        cause = c.source();
    }
    Error::connection(format!("{context}: {msg}"))
}

/// The statement that starts a snapshot read. YugabyteDB: a serializable, read-only, deferrable transaction waits out
/// the clock-skew window once (about 500 ms) and then never needs a read restart (SQLSTATE 40001) partway; it is the
/// mode YugabyteDB documents for long reads, and in the lab it did not disturb a concurrent writer (docs/3.1/yugabytedb.md).
pub(crate) fn snapshot_sql(engine: weftcheck_core::model::Engine) -> &'static str {
    if engine == weftcheck_core::model::Engine::Yugabyte {
        "START TRANSACTION ISOLATION LEVEL SERIALIZABLE, READ ONLY, DEFERRABLE"
    } else {
        "START TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY"
    }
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

pub(crate) use weftcheck_core::adapter::statement_guard as guard;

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
