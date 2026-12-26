//! Microsoft SQL Server adapter: `sys` catalog discovery into the canonical model, source reads, destination writes
//! and the ledger, over TDS (tiberius) on a private single-threaded runtime.
//!
//! Reads decode TDS values exactly from their wire form (`numeric` as its scaled integer, `datetime2` as 100 ns
//! ticks): a value Weftcheck cannot hold exactly (sub-microsecond time) is an error, never rounded. Writes send each
//! batch as one JSON document of canonical text, unpacked by `OPENJSON` and `CAST` to each column's exact type.

mod catalog;
mod destination;
mod source;

pub use destination::MssqlDestination;
pub use source::MssqlSource;

use std::time::Duration;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};
use weftcheck_core::model::{Bounded, CanonicalType, Dec, Value, calendar};
use weftcheck_core::spec::{Endpoint, Location, TlsMode};
use weftcheck_core::{Error, ErrorKind, Result};

pub(crate) type Conn = Client<Compat<TcpStream>>;

/// One connection and the runtime that drives it; every call blocks on the runtime.
pub(crate) struct Session {
    pub rt: Runtime,
    pub conn: Conn,
}

pub(crate) fn connect(ep: &Endpoint) -> Result<Session> {
    // tiberius falls back to aws-lc-rs; use ring, the provider the rest of Weftcheck uses.
    #[allow(deprecated)] // ring lacks post-quantum key exchange: see the shortcut in weftcheck-postgres tls.rs
    let _ = rustls::crypto::ring::default_provider().install_default();
    let Location::Server(url) = &ep.location else {
        return Err(Error::internal("SQL Server adapter given a non-server endpoint"));
    };
    let mut cfg = Config::new();
    cfg.host(&url.host);
    cfg.port(url.port);
    cfg.database(&url.database);
    cfg.application_name("weftcheck");
    // The password exists only in this Config; it is never formatted, logged or stored.
    cfg.authentication(AuthMethod::sql_server(
        &url.user,
        ep.resolve_password()?.unwrap_or_default(),
    ));
    match ep.tls {
        TlsMode::Disable => cfg.encryption(EncryptionLevel::NotSupported),
        // Required: no plaintext fallback. `require` encrypts without verifying the certificate.
        TlsMode::Require => {
            cfg.encryption(EncryptionLevel::Required);
            cfg.trust_cert();
        }
        TlsMode::VerifyFull => {
            cfg.encryption(EncryptionLevel::Required);
            if let Some(ca) = &ep.ca_file {
                let pem = std::fs::read(ca)
                    .map_err(|e| Error::precondition(format!("cannot read ca_file {}: {e}", ca.display())))?;
                if !String::from_utf8_lossy(&pem).contains("-----BEGIN CERTIFICATE-----") {
                    return Err(Error::precondition(format!(
                        "ca_file {} contains no certificates",
                        ca.display()
                    )));
                }
                cfg.trust_cert_ca_bundle(pem);
            }
        }
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::internal(format!("cannot start the SQL Server runtime: {e}")))?;
    let ctx = ep.describe();
    let conn = rt.block_on(async {
        let addr = cfg.get_addr();
        let tcp = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(addr))
            .await
            .map_err(|_| Error::connection(format!("{ctx}: connection timed out after 10 s")))?
            .map_err(|e| Error::connection(format!("{ctx}: {e}")))?;
        tcp.set_nodelay(true).ok();
        Client::connect(cfg, tcp.compat_write())
            .await
            .map_err(|e| ms_error(e, &ctx))
    })?;
    let mut s = Session { rt, conn };
    // Fixed session settings: errors abort the statement and its transaction, nothing is converted on overflow.
    s.simple(
        "SET XACT_ABORT ON; SET ARITHABORT ON; SET ANSI_WARNINGS ON; SET LOCK_TIMEOUT 30000",
        &ctx,
    )?;
    Ok(s)
}

impl Session {
    /// Statements without results (session settings, transaction control, the ledger DDL).
    pub fn simple(&mut self, sql: &str, ctx: &str) -> Result<()> {
        let Session { rt, conn } = self;
        rt.block_on(async {
            let s = conn.simple_query(sql).await.map_err(|e| ms_error(e, ctx))?;
            s.into_results().await.map_err(|e| ms_error(e, ctx))?;
            Ok(())
        })
    }

    /// All rows of one statement, each cell as its TDS value.
    pub fn rows(&mut self, sql: &str, params: &[Option<String>], ctx: &str) -> Result<Vec<Vec<ColumnData<'static>>>> {
        let Session { rt, conn } = self;
        rt.block_on(async {
            let p: Vec<&dyn tiberius::ToSql> = params.iter().map(|p| p as &dyn tiberius::ToSql).collect();
            let stream = conn.query(sql, &p).await.map_err(|e| ms_error(e, ctx))?;
            let rows = stream.into_first_result().await.map_err(|e| ms_error(e, ctx))?;
            Ok(rows.into_iter().map(|r| r.into_iter().collect()).collect())
        })
    }

    /// Rows streamed to `f` as they arrive.
    pub fn each(
        &mut self,
        sql: &str,
        params: &[Option<String>],
        ctx: &str,
        f: &mut dyn FnMut(Vec<ColumnData<'static>>) -> Result<()>,
    ) -> Result<()> {
        use futures_util::TryStreamExt;
        let Session { rt, conn } = self;
        rt.block_on(async {
            let p: Vec<&dyn tiberius::ToSql> = params.iter().map(|p| p as &dyn tiberius::ToSql).collect();
            let mut stream = conn
                .query(sql, &p)
                .await
                .map_err(|e| ms_error(e, ctx))?
                .into_row_stream();
            while let Some(r) = stream.try_next().await.map_err(|e| ms_error(e, ctx))? {
                f(r.into_iter().collect())?;
            }
            Ok(())
        })
    }

    pub fn execute(&mut self, sql: &str, params: &[Option<String>], ctx: &str) -> Result<u64> {
        let Session { rt, conn } = self;
        rt.block_on(async {
            let p: Vec<&dyn tiberius::ToSql> = params.iter().map(|p| p as &dyn tiberius::ToSql).collect();
            let r = conn.execute(sql, &p).await.map_err(|e| ms_error(e, ctx))?;
            Ok(r.total())
        })
    }
}

/// Server errors meaning "try again on a new connection": deadlock victim, lock timeout, connection-level failures.
const TRANSIENT: &[u32] = &[
    1205, 1222, 4060, 10053, 10054, 10060, 40197, 40501, 40613, 49918, 49919, 49920,
];

/// Maps a driver error to a typed error. Server messages that quote row values (duplicate keys, failed conversions)
/// have the values removed, so no row data reaches logs or reports.
pub(crate) fn ms_error(e: tiberius::error::Error, context: &str) -> Error {
    match e {
        tiberius::error::Error::Server(t) => {
            let code = t.code();
            let kind = if TRANSIENT.contains(&code) {
                ErrorKind::Connection
            } else {
                ErrorKind::Database
            };
            let e = Error::new(kind, format!("{context}: {} (error {code})", redact(t.message())));
            match code {
                547 => e.with_hint(
                    "a constraint refused the row: a referenced parent row may be missing, or a CHECK constraint failed",
                ),
                2601 | 2627 => e.with_hint("the row already exists in the destination: Weftcheck only inserts"),
                3952 => e.with_hint(
                    "verification reads in a snapshot: run ALTER DATABASE <name> SET ALLOW_SNAPSHOT_ISOLATION ON",
                ),
                18456 => e.with_hint("check the user, the password and that the login may connect to this database"),
                _ => e,
            }
        }
        // TLS and network failures: the driver's text (which names the failed check) and nothing else.
        other => Error::connection(format!("{context}: {other}")),
    }
}

/// Removes quoted literals and the parenthesized duplicate key from a server message. Object names SQL Server
/// quotes with double quotes are kept.
pub(crate) fn redact(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut chars = msg.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            out.push_str("'…'");
            for d in chars.by_ref() {
                if d == '\'' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    match out.find("The duplicate key value is (") {
        Some(i) => format!("{}The duplicate key value is not shown.", &out[..i]),
        None => out,
    }
}

pub(crate) fn ident(s: &str) -> String {
    format!("[{}]", s.replace(']', "]]"))
}

pub(crate) fn qualified(schema: &str, table: &str) -> String {
    format!("{}.{}", ident(schema), ident(table))
}

pub(crate) use weftcheck_core::adapter::statement_guard as guard;

/// The few fixed statements T-SQL has no guard-shaped form for: conditional ledger DDL and the session app lock.
/// Each is built only from constants and quoted identifiers.
pub(crate) fn ddl_guard(sql: &str) -> Result<()> {
    let conditional_ddl = (sql.starts_with("IF SCHEMA_ID(N'") || sql.starts_with("IF OBJECT_ID(N'"))
        && (sql.contains(") IS NULL CREATE TABLE ") || sql.contains(") IS NULL EXEC(N'CREATE SCHEMA "))
        && !sql.contains(';');
    let app_lock = sql.starts_with("DECLARE @r int; EXEC @r = sp_getapplock @Resource = @P1, ");
    if conditional_ddl || app_lock {
        Ok(())
    } else {
        guard(sql)
    }
}

/// A user-supplied invariant query. T-SQL needs no `;` between statements, so beyond "one SELECT" the text may not
/// contain a keyword that writes, runs code or changes the session, nor comments that could hide one.
pub(crate) fn invariant_sql(sql: &str) -> Result<String> {
    const DENIED: &[&str] = &[
        "INSERT",
        "UPDATE",
        "DELETE",
        "MERGE",
        "DROP",
        "ALTER",
        "CREATE",
        "EXEC",
        "EXECUTE",
        "GRANT",
        "REVOKE",
        "DENY",
        "TRUNCATE",
        "INTO",
        "BACKUP",
        "RESTORE",
        "SHUTDOWN",
        "DBCC",
        "KILL",
        "USE",
        "OPENROWSET",
        "OPENDATASOURCE",
        "OPENQUERY",
        "OPENXML",
        "WAITFOR",
        "DECLARE",
        "SET",
        "BULK",
        "RECONFIGURE",
        "GO",
        "COMMIT",
        "ROLLBACK",
        "BEGIN",
        "SAVE",
    ];
    let q = sql.trim().trim_end_matches(';').trim_end();
    let refuse = |why: &str| {
        Err(Error::precondition(format!(
            "an invariant query must be a single SELECT statement: {why}"
        )))
    };
    if q.contains(';') || q.contains("--") || q.contains("/*") {
        return refuse("no `;` or comments");
    }
    // Words outside string literals and [quoted identifiers].
    let mut words = Vec::new();
    let (mut word, mut quote) = (String::new(), None::<char>);
    for c in q.chars().chain([' ']) {
        match quote {
            Some('\'') if c == '\'' => quote = None,
            Some('[') if c == ']' => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '[' => {
                quote = Some(c);
                words.push(std::mem::take(&mut word));
            }
            None if c.is_alphanumeric() || c == '_' || c == '@' || c == '#' => word.push(c),
            None => words.push(std::mem::take(&mut word)),
        }
    }
    let words: Vec<String> = words
        .into_iter()
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_uppercase())
        .collect();
    if !matches!(words.first().map(String::as_str), Some("SELECT" | "WITH")) {
        return refuse("it must start with SELECT");
    }
    if let Some(w) = words.iter().find(|w| DENIED.contains(&w.as_str())) {
        return refuse(&format!("{w} is not allowed"));
    }
    Ok(q.to_string())
}

/// Days from 0001-01-01 (TDS `date`) to 1970-01-01.
fn epoch_from_0001() -> i64 {
    calendar::days_from_civil(1, 1, 1)
}

/// 100 ns ticks to microseconds; sub-microsecond digits cannot be held and are an error, never rounded.
fn ticks_to_micros(ticks: u64, what: &str) -> Result<i64> {
    if !ticks.is_multiple_of(10) {
        return Err(Error::database(format!(
            "{what} has sub-microsecond digits (datetime2(7) or time(7)): Weftcheck keeps microseconds, and does not round"
        )));
    }
    Ok((ticks / 10) as i64)
}

fn time_ticks(t: &tiberius::time::Time) -> u64 {
    t.increments() * 10u64.pow(7 - u32::from(t.scale()))
}

/// The canonical value of a TDS cell, as the column's canonical type.
pub(crate) fn decode(cell: ColumnData<'static>, ty: &CanonicalType, what: &dyn Fn() -> String) -> Result<Value> {
    use CanonicalType as C;
    let bad = |got: &str| Error::database(format!("{} arrived as {got}, expected {ty}", what()));
    Ok(match cell {
        ColumnData::Bit(None)
        | ColumnData::U8(None)
        | ColumnData::I16(None)
        | ColumnData::I32(None)
        | ColumnData::I64(None)
        | ColumnData::F32(None)
        | ColumnData::F64(None)
        | ColumnData::Numeric(None)
        | ColumnData::String(None)
        | ColumnData::Guid(None)
        | ColumnData::Binary(None)
        | ColumnData::Date(None)
        | ColumnData::Time(None)
        | ColumnData::DateTime(None)
        | ColumnData::SmallDateTime(None)
        | ColumnData::DateTime2(None)
        | ColumnData::DateTimeOffset(None)
        | ColumnData::Xml(None) => Value::Null,
        ColumnData::Bit(Some(b)) => match ty {
            C::Bool => Value::Bool(b),
            _ => Value::Int(i64::from(b)),
        },
        ColumnData::U8(Some(i)) => Value::Int(i64::from(i)),
        ColumnData::I16(Some(i)) => Value::Int(i64::from(i)),
        ColumnData::I32(Some(i)) => Value::Int(i64::from(i)),
        ColumnData::I64(Some(i)) => Value::Int(i),
        ColumnData::F32(Some(f)) => Value::Float(f64::from(f)),
        ColumnData::F64(Some(f)) => Value::Float(f),
        ColumnData::Numeric(Some(n)) => {
            let (v, scale) = (n.value(), u32::from(n.scale()));
            let digits = v.unsigned_abs().to_string();
            let digits = format!("{digits:0>width$}", width = scale as usize + 1);
            let (int, frac) = digits.split_at(digits.len() - scale as usize);
            let text = format!(
                "{}{int}{}{frac}",
                if v < 0 { "-" } else { "" },
                if scale > 0 { "." } else { "" }
            );
            Value::Decimal(Dec::parse(&text).ok_or_else(|| bad("an unreadable numeric"))?)
        }
        ColumnData::String(Some(s)) => match ty {
            C::Text { fixed: true, .. } => Value::Text(s.trim_end_matches(' ').to_string()),
            _ => Value::Text(s.into_owned()),
        },
        ColumnData::Xml(Some(x)) => Value::Text(x.into_owned().into_string()),
        ColumnData::Guid(Some(g)) => Value::Uuid(*g.as_bytes()),
        ColumnData::Binary(Some(b)) => Value::Bytes(b.into_owned()),
        ColumnData::Date(Some(d)) => Value::Date(Bounded::Finite(i64::from(d.days()) + epoch_from_0001())),
        ColumnData::Time(Some(t)) => Value::Time(ticks_to_micros(time_ticks(&t), &what())?),
        ColumnData::DateTime2(Some(dt)) => {
            let days = i64::from(dt.date().days()) + epoch_from_0001();
            let us = ticks_to_micros(time_ticks(&dt.time()), &what())?;
            Value::Timestamp(Bounded::Finite(calendar::compose(days, us)))
        }
        ColumnData::DateTimeOffset(Some(dto)) => {
            // TDS carries the instant in UTC plus the offset; the instant is the value (the offset is not kept).
            let dt = dto.datetime2();
            let days = i64::from(dt.date().days()) + epoch_from_0001();
            let us = ticks_to_micros(time_ticks(&dt.time()), &what())?;
            Value::TimestampTz(Bounded::Finite(calendar::compose(days, us)))
        }
        ColumnData::DateTime(Some(dt)) => {
            // 1/300 s ticks, read as SQL Server presents them: rounded to the millisecond (.000, .003, .007).
            let days = i64::from(dt.days()) + calendar::days_from_civil(1900, 1, 1);
            let ms = (i64::from(dt.seconds_fragments()) * 10 + 1) / 3;
            Value::Timestamp(Bounded::Finite(calendar::compose(days, ms * 1000)))
        }
        ColumnData::SmallDateTime(Some(dt)) => {
            let days = i64::from(dt.days()) + calendar::days_from_civil(1900, 1, 1);
            Value::Timestamp(Bounded::Finite(calendar::compose(
                days,
                i64::from(dt.seconds_fragments()) * 60_000_000,
            )))
        }
    })
}

/// The text a value is written as inside the batch JSON (then `CAST` to the column type); `None` is NULL.
pub(crate) fn write_text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::Bytes(b) => Some(b.iter().map(|x| format!("{x:02X}")).collect()),
        other => other.to_text(),
    }
}

#[cfg(test)]
mod tests;
