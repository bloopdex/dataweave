//! SQLite destination adapter. Destination tables must be STRICT (checked by the compiler): without STRICT, type
//! affinity silently converts values (`'1.50'` is stored as REAL 1.5), which no verification could then attribute.
//!
//! Canonical values are stored as INTEGER, REAL, TEXT (canonical text form, docs/spec-language.md §5) or BLOB. The
//! ledger lives in the same file, in tables named `weftcheck_*`.

use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{Connection, OpenFlags, params_from_iter};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::PathBuf;
use weftcheck_core::adapter::{BatchRecord, Destination, EventRecord, Reject, RowSink, RunRecord, statement_guard};
use weftcheck_core::model::value::float_text;
use weftcheck_core::model::{CanonicalType, Column, Dataset, Engine, ForeignKey, Table, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::{Endpoint, Location};
use weftcheck_core::{Error, ErrorKind, Result};

mod source;
pub use source::SqliteSource;

pub const LEDGER_FORMAT: i64 = 1;

pub struct SqliteDestination {
    conn: Connection,
    path: PathBuf,
    /// Held while this process runs against the database (released by the OS if it dies).
    lock: Option<File>,
}

fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn open(path: &PathBuf, read_only: bool) -> Result<Connection> {
    if !path.exists() {
        return Err(
            Error::precondition(format!("SQLite database {} does not exist", path.display())).with_hint(if read_only {
                "check the path in the spec"
            } else {
                "Weftcheck does not create the destination: create the database and its STRICT tables first (ADR-008)"
            }),
        );
    }
    let conn = Connection::open_with_flags(
        path,
        if read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
        },
    )
    .map_err(|e| Error::connection(format!("sqlite:{}: {e}", path.display())))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| sql_error(e, path))?;
    // Enforce declared foreign keys, as PostgreSQL does.
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(|e| sql_error(e, path))?;
    if read_only {
        conn.pragma_update(None, "query_only", true)
            .map_err(|e| sql_error(e, path))?;
    }
    Ok(conn)
}

fn sql_error(e: rusqlite::Error, path: &std::path::Path) -> Error {
    let kind = match &e {
        rusqlite::Error::SqliteFailure(f, _)
            if matches!(
                f.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) =>
        {
            ErrorKind::Connection
        }
        _ => ErrorKind::Database,
    };
    Error::new(kind, format!("sqlite:{}: {e}", path.display()))
}

/// STRICT column types map one-to-one; other declared types follow SQLite's affinity rules (their tables are refused).
fn canonical(declared: &str) -> CanonicalType {
    let d = declared.to_ascii_uppercase();
    match d.as_str() {
        "INTEGER" | "INT" => CanonicalType::Int { bits: 64 },
        "REAL" => CanonicalType::Float { bits: 64 },
        "TEXT" => CanonicalType::text(),
        "BLOB" => CanonicalType::Bytes,
        "ANY" | "" => CanonicalType::Opaque,
        _ if d.contains("INT") => CanonicalType::Int { bits: 64 },
        _ if d.contains("CHAR") || d.contains("CLOB") || d.contains("TEXT") => CanonicalType::text(),
        _ if d.contains("REAL") || d.contains("FLOA") || d.contains("DOUB") => CanonicalType::Float { bits: 64 },
        _ => CanonicalType::Opaque,
    }
}

/// The SQLite storage value of a canonical value; types other than Int, Float, Text and Bytes are written as their
/// canonical text (they reach a TEXT column only through the `→ Text` conversion).
fn to_sql(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Int(i) => Sql::Integer(*i),
        Value::Float(f) => Sql::Real(*f),
        Value::Bytes(b) => Sql::Blob(b.clone()),
        other => Sql::Text(other.to_text().unwrap_or_default()),
    }
}

fn from_sql(v: ValueRef, ty: &CanonicalType) -> Result<Value> {
    Ok(match (v, ty) {
        (ValueRef::Null, _) => Value::Null,
        (ValueRef::Integer(i), CanonicalType::Int { .. }) => Value::Int(i),
        (ValueRef::Real(f), CanonicalType::Float { .. }) => Value::Float(f),
        (ValueRef::Text(t), CanonicalType::Text { .. }) => Value::Text(String::from_utf8_lossy(t).into_owned()),
        (ValueRef::Blob(b), CanonicalType::Bytes) => Value::Bytes(b.to_vec()),
        (ValueRef::Integer(i), _) => Value::Text(i.to_string()),
        (ValueRef::Real(f), _) => Value::Text(float_text(f)),
        (ValueRef::Text(t), _) => Value::Text(String::from_utf8_lossy(t).into_owned()),
        (ValueRef::Blob(b), _) => Value::Bytes(b.to_vec()),
    })
}

impl SqliteDestination {
    pub fn open(ep: &Endpoint) -> Result<Self> {
        let Location::File(path) = &ep.location else {
            return Err(Error::internal("SQLite adapter given a non-SQLite endpoint"));
        };
        Ok(SqliteDestination {
            conn: open(path, false)?,
            path: path.clone(),
            lock: None,
        })
    }

    fn err(&self, e: rusqlite::Error) -> Error {
        sql_error(e, &self.path)
    }

    fn exec(&self, sql: &str, params: Vec<Sql>) -> Result<usize> {
        statement_guard(sql)?;
        self.conn
            .execute(sql, params_from_iter(params))
            .map_err(|e| self.err(e))
    }

    fn rows<T>(
        &self,
        sql: &str,
        params: Vec<Sql>,
        f: impl Fn(&rusqlite::Row) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        statement_guard(sql)?;
        let mut st = self.conn.prepare_cached(sql).map_err(|e| self.err(e))?;
        let it = st.query_map(params_from_iter(params), f).map_err(|e| self.err(e))?;
        it.collect::<rusqlite::Result<Vec<T>>>().map_err(|e| self.err(e))
    }

    fn text(s: &str) -> Sql {
        Sql::Text(s.to_string())
    }

    fn ledger_exists(&self) -> Result<bool> {
        let n: Vec<i64> = self.rows(
            "SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND name = 'weftcheck_runs'",
            vec![],
            |r| r.get(0),
        )?;
        Ok(n[0] > 0)
    }
}

fn parse_key(s: &str) -> Result<Vec<String>> {
    serde_json::from_str(s).map_err(|_| Error::ledger("a key in the ledger is not a JSON array of strings"))
}

fn json_key(k: &[String]) -> String {
    serde_json::to_string(k).expect("strings serialize")
}

/// A batch row as stored: seq, low key, high key, the four counts, fingerprint.
type RawBatch = (i64, Option<String>, String, [i64; 4], String);

const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ', 'now')";

impl Destination for SqliteDestination {
    fn discover(&mut self) -> Result<Dataset> {
        let names: Vec<(String, bool)> = self.rows(
            "SELECT name, strict FROM pragma_table_list WHERE schema = 'main' AND type = 'table' \
             AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' AND name NOT LIKE 'weftcheck\\_%' ESCAPE '\\' ORDER BY name",
            vec![],
            |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)),
        )?;
        let mut tables = BTreeMap::new();
        for (name, strict) in names {
            let cols: Vec<(String, String, bool, Option<String>, i64, i64)> = self.rows(
                "SELECT name, type, \"notnull\", dflt_value, pk, hidden FROM pragma_table_xinfo(?1) ORDER BY cid",
                vec![Self::text(&name)],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )?;
            let mut pk: Vec<(i64, String)> = cols.iter().filter(|c| c.4 > 0).map(|c| (c.4, c.0.clone())).collect();
            pk.sort();
            let primary_key: Vec<String> = pk.into_iter().map(|(_, n)| n).collect();
            // A single INTEGER PRIMARY KEY is the rowid: assigned automatically when omitted.
            let rowid_alias = primary_key.len() == 1
                && cols
                    .iter()
                    .any(|c| c.0 == primary_key[0] && c.1.eq_ignore_ascii_case("INTEGER"));
            let columns = cols
                .iter()
                .map(|(n, ty, notnull, dflt, pkpos, hidden)| Column {
                    name: n.clone(),
                    ty: canonical(ty),
                    native: ty.clone(),
                    // SQLite allows NULL in non-INTEGER primary key columns unless declared NOT NULL; STRICT does not change that.
                    nullable: !*notnull && !(*pkpos > 0 && rowid_alias),
                    default: dflt
                        .clone()
                        .or_else(|| (rowid_alias && *pkpos > 0).then(|| "rowid".to_string())),
                    identity: None,
                    generated: *hidden == 2 || *hidden == 3,
                    sequence: None,
                    unsigned: false,
                    fraction_digits: None,
                })
                .collect();
            let indexes: Vec<String> = self.rows(
                "SELECT name FROM pragma_index_list(?1) WHERE \"unique\" = 1 AND partial = 0 AND origin <> 'pk' ORDER BY name",
                vec![Self::text(&name)],
                |r| r.get(0),
            )?;
            let mut uniques = Vec::new();
            for ix in indexes {
                let cols: Vec<Option<String>> = self.rows(
                    "SELECT name FROM pragma_index_info(?1) ORDER BY seqno",
                    vec![Self::text(&ix)],
                    |r| r.get(0),
                )?;
                // Expression indexes have NULL column names.
                if let Some(cols) = cols.into_iter().collect::<Option<Vec<_>>>() {
                    uniques.push(cols);
                }
            }
            let fks: Vec<(i64, String, String, Option<String>)> = self.rows(
                "SELECT id, \"table\", \"from\", \"to\" FROM pragma_foreign_key_list(?1) ORDER BY id, seq",
                vec![Self::text(&name)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let mut foreign_keys: Vec<ForeignKey> = Vec::new();
            for (id, parent, from, to) in fks {
                let fk_name = format!("{name}_fk{id}");
                if foreign_keys.last().is_none_or(|f| f.name != fk_name) {
                    foreign_keys.push(ForeignKey {
                        name: fk_name,
                        columns: vec![],
                        parent_table: parent.clone(),
                        parent_columns: vec![],
                    });
                }
                let f = foreign_keys.last_mut().expect("pushed");
                f.columns.push(from);
                f.parent_columns.push(to.unwrap_or_default());
            }
            // A reference without column names targets the parent's primary key.
            for f in foreign_keys
                .iter_mut()
                .filter(|f| f.parent_columns.iter().any(String::is_empty))
            {
                let parent_pk: Vec<String> = self.rows(
                    "SELECT name FROM pragma_table_info(?1) WHERE pk > 0 ORDER BY pk",
                    vec![Self::text(&f.parent_table)],
                    |r| r.get(0),
                )?;
                f.parent_columns = parent_pk;
            }
            tables.insert(
                name.clone(),
                Table {
                    name,
                    columns,
                    primary_key,
                    uniques,
                    foreign_keys,
                    estimated_rows: None,
                    strict,
                },
            );
        }
        Ok(Dataset {
            engine: Engine::Sqlite,
            namespace: "main".into(),
            tables,
        })
    }

    fn lock(&mut self) -> Result<()> {
        // The file lock is not the connection's: a reconnect keeps it, and a second handle would conflict with it.
        if self.lock.is_some() {
            return Ok(());
        }
        let mut p = self.path.clone().into_os_string();
        p.push(".weftcheck-lock");
        let f = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&p)
            .map_err(|e| Error::precondition(format!("cannot open lock file: {e}")))?;
        match f.try_lock() {
            Ok(()) => {
                self.lock = Some(f);
                Ok(())
            }
            Err(_) => Err(
                Error::precondition("another Weftcheck process is running against this destination").with_hint(
                    "the lock is an OS file lock beside the database: it is released when that process ends",
                ),
            ),
        }
    }

    fn ensure_ledger(&mut self) -> Result<()> {
        let ddl = [
            "CREATE TABLE IF NOT EXISTS weftcheck_ledger_meta (format INTEGER NOT NULL) STRICT",
            "CREATE TABLE IF NOT EXISTS weftcheck_runs (run_id TEXT PRIMARY KEY, created_at TEXT NOT NULL, spec_hash TEXT NOT NULL, \
             plan_hash TEXT NOT NULL, spec_text TEXT NOT NULL, tool_version TEXT NOT NULL, source TEXT NOT NULL, \
             destination TEXT NOT NULL, fingerprint_key TEXT NOT NULL) STRICT",
            "CREATE TABLE IF NOT EXISTS weftcheck_run_events (id INTEGER PRIMARY KEY, run_id TEXT NOT NULL REFERENCES weftcheck_runs, \
             at TEXT NOT NULL, event TEXT NOT NULL, target TEXT, detail TEXT NOT NULL) STRICT",
            "CREATE TABLE IF NOT EXISTS weftcheck_batches (run_id TEXT NOT NULL REFERENCES weftcheck_runs, target TEXT NOT NULL, \
             seq INTEGER NOT NULL, low_key TEXT, high_key TEXT NOT NULL, rows_read INTEGER NOT NULL, rows_written INTEGER NOT NULL, \
             rows_filtered INTEGER NOT NULL, rows_rejected INTEGER NOT NULL, fingerprint TEXT NOT NULL, committed_at TEXT NOT NULL, \
             PRIMARY KEY (run_id, target, seq)) STRICT",
            "CREATE TABLE IF NOT EXISTS weftcheck_rejects (run_id TEXT NOT NULL, target TEXT NOT NULL, seq INTEGER NOT NULL, \
             source_key TEXT NOT NULL, message TEXT NOT NULL, FOREIGN KEY (run_id, target, seq) REFERENCES weftcheck_batches) STRICT",
            "CREATE TABLE IF NOT EXISTS weftcheck_verifications (id INTEGER PRIMARY KEY, run_id TEXT NOT NULL REFERENCES weftcheck_runs, \
             at TEXT NOT NULL, outcome TEXT NOT NULL, report TEXT NOT NULL) STRICT",
        ];
        for s in ddl {
            self.exec(s, vec![])?;
        }
        self.exec(
            "INSERT INTO weftcheck_ledger_meta (format) SELECT ?1 WHERE NOT EXISTS (SELECT 1 FROM weftcheck_ledger_meta)",
            vec![Sql::Integer(LEDGER_FORMAT)],
        )?;
        let formats: Vec<i64> = self.rows("SELECT format FROM weftcheck_ledger_meta", vec![], |r| r.get(0))?;
        if formats != [LEDGER_FORMAT] {
            return Err(Error::ledger(format!(
                "ledger has format {formats:?}; this Weftcheck reads format {LEDGER_FORMAT}"
            )));
        }
        Ok(())
    }

    fn runs(&mut self) -> Result<Vec<RunRecord>> {
        if !self.ledger_exists()? {
            return Ok(Vec::new());
        }
        self.rows(
            "SELECT run_id, created_at, spec_hash, plan_hash, spec_text, tool_version, source, destination, fingerprint_key \
             FROM weftcheck_runs ORDER BY created_at, run_id",
            vec![],
            |r| {
                Ok(RunRecord {
                    run_id: r.get(0)?,
                    created_at: r.get(1)?,
                    spec_hash: r.get(2)?,
                    plan_hash: r.get(3)?,
                    spec_text: r.get(4)?,
                    tool_version: r.get(5)?,
                    source: r.get(6)?,
                    destination: r.get(7)?,
                    fingerprint_key: r.get(8)?,
                })
            },
        )
    }

    fn events(&mut self, run_id: &str) -> Result<Vec<EventRecord>> {
        self.rows(
            "SELECT run_id, at, event, target, detail FROM weftcheck_run_events WHERE run_id = ?1 ORDER BY id",
            vec![Self::text(run_id)],
            |r| {
                Ok(EventRecord {
                    run_id: r.get(0)?,
                    at: r.get(1)?,
                    event: r.get(2)?,
                    target: r.get(3)?,
                    detail: r.get(4)?,
                })
            },
        )
    }

    fn batches(&mut self, run_id: &str, target: &str) -> Result<Vec<BatchRecord>> {
        let raw: Vec<RawBatch> = self.rows(
            "SELECT seq, low_key, high_key, rows_read, rows_written, rows_filtered, rows_rejected, fingerprint \
             FROM weftcheck_batches WHERE run_id = ?1 AND target = ?2 ORDER BY seq",
            vec![Self::text(run_id), Self::text(target)],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    [r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?],
                    r.get(7)?,
                ))
            },
        )?;
        raw.into_iter()
            .map(|(seq, low, high, n, fingerprint)| {
                Ok(BatchRecord {
                    run_id: run_id.into(),
                    target: target.into(),
                    seq,
                    low: low.map(|s| parse_key(&s)).transpose()?,
                    high: parse_key(&high)?,
                    read: n[0],
                    written: n[1],
                    filtered: n[2],
                    rejected: n[3],
                    fingerprint,
                })
            })
            .collect()
    }

    fn rejected_keys(&mut self, run_id: &str, target: &str) -> Result<Vec<Vec<String>>> {
        let keys: Vec<String> = self.rows(
            "SELECT source_key FROM weftcheck_rejects WHERE run_id = ?1 AND target = ?2",
            vec![Self::text(run_id), Self::text(target)],
            |r| r.get(0),
        )?;
        keys.iter().map(|k| parse_key(k)).collect()
    }

    fn create_run(&mut self, r: &RunRecord) -> Result<()> {
        let sql = format!(
            "INSERT INTO weftcheck_runs (run_id, created_at, spec_hash, plan_hash, spec_text, tool_version, source, destination, fingerprint_key) \
             VALUES (?1, {NOW}, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
        );
        let p = [
            &r.run_id,
            &r.spec_hash,
            &r.plan_hash,
            &r.spec_text,
            &r.tool_version,
            &r.source,
            &r.destination,
            &r.fingerprint_key,
        ];
        self.exec(&sql, p.iter().map(|s| Self::text(s)).collect())?;
        Ok(())
    }

    fn append_event(&mut self, e: &EventRecord) -> Result<()> {
        let sql = format!(
            "INSERT INTO weftcheck_run_events (run_id, at, event, target, detail) VALUES (?1, {NOW}, ?2, ?3, ?4)"
        );
        let target = e.target.as_deref().map(Self::text).unwrap_or(Sql::Null);
        self.exec(
            &sql,
            vec![
                Self::text(&e.run_id),
                Self::text(&e.event),
                target,
                Self::text(&e.detail),
            ],
        )?;
        Ok(())
    }

    fn append_verification(&mut self, run_id: &str, outcome: &str, report_json: &str) -> Result<()> {
        let sql =
            format!("INSERT INTO weftcheck_verifications (run_id, at, outcome, report) VALUES (?1, {NOW}, ?2, ?3)");
        self.exec(
            &sql,
            vec![Self::text(run_id), Self::text(outcome), Self::text(report_json)],
        )?;
        Ok(())
    }

    fn is_empty(&mut self, table: &str) -> Result<bool> {
        let n: Vec<i64> = self.rows(
            &format!("SELECT EXISTS (SELECT 1 FROM {})", ident(table)),
            vec![],
            |r| r.get(0),
        )?;
        Ok(n[0] == 0)
    }

    fn write_batch(&mut self, t: &TargetPlan, rows: &[Vec<Value>], rejects: &[Reject], b: &BatchRecord) -> Result<()> {
        let names: Vec<String> = t.columns.iter().map(|c| ident(&c.name)).collect();
        let marks: Vec<String> = (1..=t.columns.len()).map(|i| format!("?{i}")).collect();
        let insert = format!(
            "INSERT INTO {} ({}) VALUES ({})",
            ident(&t.name),
            names.join(", "),
            marks.join(", ")
        );
        let batch_sql = format!(
            "INSERT INTO weftcheck_batches (run_id, target, seq, low_key, high_key, rows_read, rows_written, rows_filtered, \
             rows_rejected, fingerprint, committed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, {NOW})"
        );
        let reject_sql =
            "INSERT INTO weftcheck_rejects (run_id, target, seq, source_key, message) VALUES (?1, ?2, ?3, ?4, ?5)";
        for s in [
            "BEGIN IMMEDIATE",
            insert.as_str(),
            batch_sql.as_str(),
            reject_sql,
            "COMMIT",
            "ROLLBACK",
        ] {
            statement_guard(s)?;
        }
        let path = self.path.clone();
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| sql_error(e, &path))?;
        {
            let mut st = tx.prepare_cached(&insert).map_err(|e| sql_error(e, &path))?;
            for r in rows {
                st.execute(params_from_iter(r.iter().map(to_sql)))
                    .map_err(|e| sql_error(e, &path))?;
            }
            let low = b.low.as_deref().map(|k| Sql::Text(json_key(k))).unwrap_or(Sql::Null);
            tx.execute(
                &batch_sql,
                params_from_iter([
                    Sql::Text(b.run_id.clone()),
                    Sql::Text(b.target.clone()),
                    Sql::Integer(b.seq),
                    low,
                    Sql::Text(json_key(&b.high)),
                    Sql::Integer(b.read),
                    Sql::Integer(b.written),
                    Sql::Integer(b.filtered),
                    Sql::Integer(b.rejected),
                    Sql::Text(b.fingerprint.clone()),
                ]),
            )
            .map_err(|e| sql_error(e, &path))?;
            let mut rj = tx.prepare_cached(reject_sql).map_err(|e| sql_error(e, &path))?;
            for r in rejects {
                rj.execute(params_from_iter([
                    Sql::Text(b.run_id.clone()),
                    Sql::Text(b.target.clone()),
                    Sql::Integer(b.seq),
                    Sql::Text(json_key(&r.key)),
                    Sql::Text(r.message.clone()),
                ]))
                .map_err(|e| sql_error(e, &path))?;
            }
        }
        // Dropping the transaction on any error above rolls it back.
        tx.commit().map_err(|e| sql_error(e, &path))
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        statement_guard("BEGIN")?;
        self.conn.execute_batch("BEGIN").map_err(|e| sql_error(e, &self.path))?;
        // A read transaction takes its snapshot at the first read.
        self.rows("SELECT count(*) FROM sqlite_schema", vec![], |r| r.get::<_, i64>(0))?;
        Ok(())
    }

    fn end_snapshot(&mut self) -> Result<()> {
        self.conn.execute_batch("COMMIT").map_err(|e| sql_error(e, &self.path))
    }

    fn scan(&mut self, t: &TargetPlan, sink: RowSink) -> Result<()> {
        let names: Vec<String> = t.columns.iter().map(|c| ident(&c.name)).collect();
        let sql = format!("SELECT {} FROM {}", names.join(", "), ident(&t.name));
        statement_guard(&sql)?;
        let path = self.path.clone();
        let mut st = self.conn.prepare(&sql).map_err(|e| sql_error(e, &path))?;
        let mut rows = st.query([]).map_err(|e| sql_error(e, &path))?;
        while let Some(r) = rows.next().map_err(|e| sql_error(e, &path))? {
            let mut out = Vec::with_capacity(t.columns.len());
            for (i, c) in t.columns.iter().enumerate() {
                out.push(from_sql(r.get_ref(i).map_err(|e| sql_error(e, &path))?, &c.column.ty)?);
            }
            sink(out)?;
        }
        Ok(())
    }

    fn dangling(
        &mut self,
        child: &TargetPlan,
        child_columns: &[String],
        parent: &TargetPlan,
        parent_columns: &[String],
    ) -> Result<u64> {
        let not_null: Vec<String> = child_columns
            .iter()
            .map(|c| format!("c.{} IS NOT NULL", ident(c)))
            .collect();
        let join: Vec<String> = child_columns
            .iter()
            .zip(parent_columns)
            .map(|(c, p)| format!("p.{} = c.{}", ident(p), ident(c)))
            .collect();
        let sql = format!(
            "SELECT count(*) FROM {} AS c WHERE {} AND NOT EXISTS (SELECT 1 FROM {} AS p WHERE {})",
            ident(&child.name),
            not_null.join(" AND "),
            ident(&parent.name),
            join.join(" AND ")
        );
        Ok(self.rows(&sql, vec![], |r| r.get::<_, i64>(0))?[0] as u64)
    }

    fn query_scalar(&mut self, sql: &str) -> Result<Value> {
        let q = sql.trim().trim_end_matches(';').trim_end();
        let head = q.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
        if !matches!(head.as_str(), "SELECT" | "WITH") || q.contains(';') {
            return Err(Error::precondition(
                "an invariant query must be a single SELECT statement",
            ));
        }
        let path = self.path.clone();
        let mut st = self.conn.prepare(q).map_err(|e| sql_error(e, &path))?;
        if !st.readonly() {
            return Err(Error::precondition("an invariant query must not write"));
        }
        let mut rows = st.query([]).map_err(|e| sql_error(e, &path))?;
        let Some(r) = rows.next().map_err(|e| sql_error(e, &path))? else {
            return Err(Error::precondition(
                "an invariant query must return one row, it returned 0",
            ));
        };
        let v = match r.get_ref(0).map_err(|e| sql_error(e, &path))? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(i) => Value::Int(i),
            ValueRef::Real(f) => Value::Float(f),
            ValueRef::Text(t) => Value::Text(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(b) => Value::Bytes(b.to_vec()),
        };
        if rows.next().map_err(|e| sql_error(e, &path))?.is_some() {
            return Err(Error::precondition("an invariant query must return one row"));
        }
        Ok(v)
    }

    fn reconnect(&mut self) -> Result<()> {
        self.conn = open(&self.path, false)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_holder_keeps_its_lock_across_a_reconnect_and_others_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.db");
        rusqlite::Connection::open(&path).unwrap();
        let ep = weftcheck_core::spec::parse_endpoint(
            &format!("[endpoint]\nengine = \"sqlite\"\npath = '{}'\n", path.display()),
            None,
        )
        .unwrap();
        let mut a = SqliteDestination::open(&ep).unwrap();
        a.lock().unwrap();
        a.reconnect().unwrap();
        a.lock()
            .expect("a reconnect keeps the file lock, so taking it again succeeds");
        let mut b = SqliteDestination::open(&ep).unwrap();
        assert_eq!(b.lock().unwrap_err().kind, weftcheck_core::ErrorKind::Precondition);
        drop(a);
        b.lock().expect("released when the holder is dropped");
    }

    #[test]
    fn strict_types_map_one_to_one() {
        assert_eq!(canonical("INTEGER"), CanonicalType::Int { bits: 64 });
        assert_eq!(canonical("real"), CanonicalType::Float { bits: 64 });
        assert_eq!(canonical("TEXT"), CanonicalType::text());
        assert_eq!(canonical("BLOB"), CanonicalType::Bytes);
        assert_eq!(canonical("ANY"), CanonicalType::Opaque);
    }

    #[test]
    fn values_round_trip_through_storage_classes() {
        let col = |ty| ty;
        for (v, ty) in [
            (Value::Int(-5), col(CanonicalType::Int { bits: 64 })),
            (Value::Float(0.1), col(CanonicalType::Float { bits: 64 })),
            (Value::Text("é".into()), col(CanonicalType::text())),
            (Value::Bytes(vec![0, 255]), col(CanonicalType::Bytes)),
        ] {
            let s = to_sql(&v);
            let back = from_sql(ValueRef::from(&s), &ty).unwrap();
            assert_eq!(back, v);
        }
    }
}
