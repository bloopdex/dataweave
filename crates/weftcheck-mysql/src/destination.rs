//! The destination side: guarded inserts, the ledger, the migration lock and snapshot scans.
//!
//! In MySQL a schema is a database, and one server often holds many. The ledger therefore lives inside the
//! destination schema itself, in tables named `weftcheck_*` (as in SQLite), so two destinations on one server never
//! share runs. Discovery hides those tables.

use crate::source::open;
use crate::{catalog, from_mysql, guard, ident, my_error, qualified, scalar, to_param};
use mysql::prelude::Queryable;
use mysql::{Conn, Row};
use weftcheck_core::adapter::{BatchRecord, Destination, EventRecord, Reject, RowSink, RunRecord};
use weftcheck_core::model::{Dataset, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::Endpoint;
use weftcheck_core::{Error, Result};

pub const LEDGER_FORMAT: i64 = 1;

/// The most rows one INSERT statement carries (MySQL allows 65,535 placeholders per statement).
const MAX_ROWS_PER_INSERT: usize = 1000;

pub struct MysqlDestination {
    conn: Conn,
    ep: Endpoint,
}

const ISO: &str = "'%Y-%m-%dT%H:%i:%s.%fZ'";

fn key_json(k: &[String]) -> String {
    serde_json::to_string(k).expect("strings serialize")
}

fn parse_key(s: &str) -> Result<Vec<String>> {
    serde_json::from_str(s).map_err(|_| Error::ledger("a key in the ledger is not a JSON array of strings"))
}

fn text(s: &str) -> mysql::Value {
    mysql::Value::Bytes(s.as_bytes().to_vec())
}

impl MysqlDestination {
    pub fn connect(ep: &Endpoint) -> Result<Self> {
        Ok(MysqlDestination {
            conn: open(ep, false)?,
            ep: ep.clone(),
        })
    }

    fn ctx(&self) -> String {
        format!("destination {}", self.ep.describe())
    }

    fn ledger(&self, table: &str) -> String {
        qualified(&self.ep.schema, &format!("weftcheck_{table}"))
    }

    fn exec(&mut self, sql: &str, params: Vec<mysql::Value>) -> Result<()> {
        guard(sql)?;
        let ctx = self.ctx();
        // MySQL refuses transaction control and DDL in the prepared-statement protocol: parameterless
        // statements go as text.
        if params.is_empty() {
            return self.conn.query_drop(sql).map_err(|e| my_error(e, &ctx));
        }
        self.conn
            .exec_drop(sql, mysql::Params::Positional(params))
            .map_err(|e| my_error(e, &ctx))
    }

    fn rows(&mut self, sql: &str, params: Vec<mysql::Value>) -> Result<Vec<Row>> {
        guard(sql)?;
        let ctx = self.ctx();
        let p = if params.is_empty() {
            mysql::Params::Empty
        } else {
            mysql::Params::Positional(params)
        };
        self.conn.exec(sql, p).map_err(|e| my_error(e, &ctx))
    }

    fn ledger_exists(&mut self) -> Result<bool> {
        let schema = self.ep.schema.clone();
        let r = self.rows(
            "SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = 'weftcheck_runs'",
            vec![text(&schema)],
        )?;
        Ok(r.first().and_then(|r| r.get::<i64, _>(0)).unwrap_or(0) > 0)
    }

    fn insert_rows(&mut self, t: &TargetPlan, rows: &[Vec<Value>]) -> Result<()> {
        let names: Vec<String> = t.columns.iter().map(|c| ident(&c.name)).collect();
        let one = format!("({})", vec!["?"; names.len()].join(", "));
        let per = (65_535 / names.len().max(1)).clamp(1, MAX_ROWS_PER_INSERT);
        for chunk in rows.chunks(per) {
            let sql = format!(
                "INSERT INTO {} ({}) VALUES {}",
                qualified(&self.ep.schema, &t.name),
                names.join(", "),
                vec![one.as_str(); chunk.len()].join(", ")
            );
            let params = chunk.iter().flat_map(|r| r.iter().map(to_param)).collect();
            self.exec(&sql, params)?;
        }
        Ok(())
    }
}

fn opt_text(r: &Row, i: usize) -> Option<String> {
    r.get_opt::<Option<String>, _>(i).and_then(|v| v.ok()).flatten()
}

fn req_text(r: &Row, i: usize) -> String {
    opt_text(r, i).unwrap_or_default()
}

fn int(r: &Row, i: usize) -> i64 {
    r.get_opt::<i64, _>(i).and_then(|v| v.ok()).unwrap_or(0)
}

impl Destination for MysqlDestination {
    fn discover(&mut self) -> Result<Dataset> {
        let ctx = self.ctx();
        let mut d = catalog::discover(&mut self.conn, &self.ep.schema, self.ep.engine, &ctx)?;
        d.tables.retain(|name, _| !name.starts_with("weftcheck_"));
        Ok(d)
    }

    /// A named lock per destination schema, held by this session until it disconnects.
    fn lock(&mut self) -> Result<()> {
        let name = format!("weftcheck:{}", &blake3_hex(self.ep.schema.as_bytes())[..40]);
        let r = self.rows("SELECT GET_LOCK(?, 0)", vec![text(&name)])?;
        if r.first().and_then(|r| r.get::<Option<i64>, _>(0)).flatten() == Some(1) {
            Ok(())
        } else {
            Err(
                Error::precondition("another Weftcheck process is running against this destination").with_hint(
                    "the lock is a server-side named lock (GET_LOCK): it is released when that session ends",
                ),
            )
        }
    }

    fn ensure_ledger(&mut self) -> Result<()> {
        let opts = "ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin";
        let ddl = [
            format!(
                "CREATE TABLE IF NOT EXISTS {} (format INT NOT NULL) {opts}",
                self.ledger("ledger_meta")
            ),
            format!(
                "CREATE TABLE IF NOT EXISTS {} (run_id VARCHAR(64) PRIMARY KEY, created_at DATETIME(6) NOT NULL, \
                 spec_hash VARCHAR(64) NOT NULL, plan_hash VARCHAR(64) NOT NULL, spec_text LONGTEXT NOT NULL, \
                 tool_version VARCHAR(64) NOT NULL, source TEXT NOT NULL, destination TEXT NOT NULL, \
                 fingerprint_key VARCHAR(64) NOT NULL) {opts}",
                self.ledger("runs")
            ),
            format!(
                "CREATE TABLE IF NOT EXISTS {} (id BIGINT AUTO_INCREMENT PRIMARY KEY, run_id VARCHAR(64) NOT NULL, \
                 at DATETIME(6) NOT NULL, event VARCHAR(64) NOT NULL, target VARCHAR(255), detail TEXT NOT NULL, \
                 FOREIGN KEY (run_id) REFERENCES {} (run_id)) {opts}",
                self.ledger("run_events"),
                self.ledger("runs")
            ),
            format!(
                "CREATE TABLE IF NOT EXISTS {} (run_id VARCHAR(64) NOT NULL, target VARCHAR(255) NOT NULL, \
                 seq BIGINT NOT NULL, low_key LONGTEXT, high_key LONGTEXT NOT NULL, rows_read BIGINT NOT NULL, \
                 rows_written BIGINT NOT NULL, rows_filtered BIGINT NOT NULL, rows_rejected BIGINT NOT NULL, \
                 fingerprint VARCHAR(64) NOT NULL, committed_at DATETIME(6) NOT NULL, PRIMARY KEY (run_id, target, seq), \
                 FOREIGN KEY (run_id) REFERENCES {} (run_id)) {opts}",
                self.ledger("batches"),
                self.ledger("runs")
            ),
            format!(
                "CREATE TABLE IF NOT EXISTS {} (id BIGINT AUTO_INCREMENT PRIMARY KEY, run_id VARCHAR(64) NOT NULL, \
                 target VARCHAR(255) NOT NULL, seq BIGINT NOT NULL, source_key LONGTEXT NOT NULL, message TEXT NOT NULL, \
                 FOREIGN KEY (run_id, target, seq) REFERENCES {} (run_id, target, seq)) {opts}",
                self.ledger("rejects"),
                self.ledger("batches")
            ),
            format!(
                "CREATE TABLE IF NOT EXISTS {} (id BIGINT AUTO_INCREMENT PRIMARY KEY, run_id VARCHAR(64) NOT NULL, \
                 at DATETIME(6) NOT NULL, outcome VARCHAR(32) NOT NULL, report LONGTEXT NOT NULL, \
                 FOREIGN KEY (run_id) REFERENCES {} (run_id)) {opts}",
                self.ledger("verifications"),
                self.ledger("runs")
            ),
        ];
        for s in &ddl {
            self.exec(s, vec![])?;
        }
        let meta = self.ledger("ledger_meta");
        self.exec(
            &format!("INSERT INTO {meta} (format) SELECT ? FROM DUAL WHERE NOT EXISTS (SELECT 1 FROM {meta})"),
            vec![mysql::Value::Int(LEDGER_FORMAT)],
        )?;
        let formats: Vec<i64> = self
            .rows(&format!("SELECT format FROM {meta}"), vec![])?
            .iter()
            .map(|r| int(r, 0))
            .collect();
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
        let sql = format!(
            "SELECT run_id, DATE_FORMAT(created_at, {ISO}), spec_hash, plan_hash, spec_text, tool_version, source, \
             destination, fingerprint_key FROM {} ORDER BY created_at, run_id",
            self.ledger("runs")
        );
        Ok(self
            .rows(&sql, vec![])?
            .iter()
            .map(|r| RunRecord {
                run_id: req_text(r, 0),
                created_at: req_text(r, 1),
                spec_hash: req_text(r, 2),
                plan_hash: req_text(r, 3),
                spec_text: req_text(r, 4),
                tool_version: req_text(r, 5),
                source: req_text(r, 6),
                destination: req_text(r, 7),
                fingerprint_key: req_text(r, 8),
            })
            .collect())
    }

    fn events(&mut self, run_id: &str) -> Result<Vec<EventRecord>> {
        let sql = format!(
            "SELECT run_id, DATE_FORMAT(at, {ISO}), event, target, detail FROM {} WHERE run_id = ? ORDER BY id",
            self.ledger("run_events")
        );
        Ok(self
            .rows(&sql, vec![text(run_id)])?
            .iter()
            .map(|r| EventRecord {
                run_id: req_text(r, 0),
                at: req_text(r, 1),
                event: req_text(r, 2),
                target: opt_text(r, 3),
                detail: req_text(r, 4),
            })
            .collect())
    }

    fn batches(&mut self, run_id: &str, target: &str) -> Result<Vec<BatchRecord>> {
        let sql = format!(
            "SELECT seq, low_key, high_key, rows_read, rows_written, rows_filtered, rows_rejected, fingerprint \
             FROM {} WHERE run_id = ? AND target = ? ORDER BY seq",
            self.ledger("batches")
        );
        self.rows(&sql, vec![text(run_id), text(target)])?
            .iter()
            .map(|r| {
                Ok(BatchRecord {
                    run_id: run_id.into(),
                    target: target.into(),
                    seq: int(r, 0),
                    low: opt_text(r, 1).map(|s| parse_key(&s)).transpose()?,
                    high: parse_key(&req_text(r, 2))?,
                    read: int(r, 3),
                    written: int(r, 4),
                    filtered: int(r, 5),
                    rejected: int(r, 6),
                    fingerprint: req_text(r, 7),
                })
            })
            .collect()
    }

    fn rejected_keys(&mut self, run_id: &str, target: &str) -> Result<Vec<Vec<String>>> {
        let sql = format!(
            "SELECT source_key FROM {} WHERE run_id = ? AND target = ? ORDER BY id",
            self.ledger("rejects")
        );
        self.rows(&sql, vec![text(run_id), text(target)])?
            .iter()
            .map(|r| parse_key(&req_text(r, 0)))
            .collect()
    }

    fn create_run(&mut self, r: &RunRecord) -> Result<()> {
        let sql = format!(
            "INSERT INTO {} (run_id, created_at, spec_hash, plan_hash, spec_text, tool_version, source, destination, \
             fingerprint_key) VALUES (?, UTC_TIMESTAMP(6), ?, ?, ?, ?, ?, ?, ?)",
            self.ledger("runs")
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
        self.exec(&sql, p.iter().map(|s| text(s)).collect())
    }

    fn append_event(&mut self, e: &EventRecord) -> Result<()> {
        let sql = format!(
            "INSERT INTO {} (run_id, at, event, target, detail) VALUES (?, UTC_TIMESTAMP(6), ?, ?, ?)",
            self.ledger("run_events")
        );
        let target = e.target.as_deref().map(text).unwrap_or(mysql::Value::NULL);
        self.exec(&sql, vec![text(&e.run_id), text(&e.event), target, text(&e.detail)])
    }

    fn append_verification(&mut self, run_id: &str, outcome: &str, report_json: &str) -> Result<()> {
        let sql = format!(
            "INSERT INTO {} (run_id, at, outcome, report) VALUES (?, UTC_TIMESTAMP(6), ?, ?)",
            self.ledger("verifications")
        );
        self.exec(&sql, vec![text(run_id), text(outcome), text(report_json)])
    }

    fn is_empty(&mut self, table: &str) -> Result<bool> {
        let sql = format!("SELECT EXISTS (SELECT 1 FROM {})", qualified(&self.ep.schema, table));
        Ok(self.rows(&sql, vec![])?.first().map(|r| int(r, 0)).unwrap_or(0) == 0)
    }

    fn write_batch(&mut self, t: &TargetPlan, rows: &[Vec<Value>], rejects: &[Reject], b: &BatchRecord) -> Result<()> {
        self.exec("START TRANSACTION", vec![])?;
        let result = (|| {
            self.insert_rows(t, rows)?;
            let sql = format!(
                "INSERT INTO {} (run_id, target, seq, low_key, high_key, rows_read, rows_written, rows_filtered, \
                 rows_rejected, fingerprint, committed_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, UTC_TIMESTAMP(6))",
                self.ledger("batches")
            );
            let low = b
                .low
                .as_deref()
                .map(|k| text(&key_json(k)))
                .unwrap_or(mysql::Value::NULL);
            self.exec(
                &sql,
                vec![
                    text(&b.run_id),
                    text(&b.target),
                    mysql::Value::Int(b.seq),
                    low,
                    text(&key_json(&b.high)),
                    mysql::Value::Int(b.read),
                    mysql::Value::Int(b.written),
                    mysql::Value::Int(b.filtered),
                    mysql::Value::Int(b.rejected),
                    text(&b.fingerprint),
                ],
            )?;
            let reject_sql = format!(
                "INSERT INTO {} (run_id, target, seq, source_key, message) VALUES (?, ?, ?, ?, ?)",
                self.ledger("rejects")
            );
            for r in rejects {
                self.exec(
                    &reject_sql,
                    vec![
                        text(&b.run_id),
                        text(&b.target),
                        mysql::Value::Int(b.seq),
                        text(&key_json(&r.key)),
                        text(&r.message),
                    ],
                )?;
            }
            weftcheck_core::run::failpoint("mysql_before_commit");
            self.exec("COMMIT", vec![])
        })();
        if result.is_err() {
            // The connection may be gone; the server rolls back an unfinished transaction when it is.
            let _ = self.exec("ROLLBACK", vec![]);
        }
        result
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        self.exec("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ", vec![])?;
        self.exec("START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY", vec![])
    }

    fn end_snapshot(&mut self) -> Result<()> {
        self.exec("COMMIT", vec![])
    }

    fn scan(&mut self, t: &TargetPlan, sink: RowSink) -> Result<()> {
        let names: Vec<String> = t.columns.iter().map(|c| ident(&c.name)).collect();
        let sql = format!(
            "SELECT {} FROM {}",
            names.join(", "),
            qualified(&self.ep.schema, &t.name)
        );
        guard(&sql)?;
        let ctx = self.ctx();
        let result = self.conn.exec_iter(sql, ()).map_err(|e| my_error(e, &ctx))?;
        for r in result {
            let r = r.map_err(|e| my_error(e, &ctx))?;
            let mut out = Vec::with_capacity(t.columns.len());
            for (v, c) in r.unwrap().into_iter().zip(&t.columns) {
                out.push(from_mysql(v, &c.column.ty, &|| format!("{}.{}", t.name, c.name))?);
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
            "SELECT COUNT(*) FROM {} AS c WHERE {} AND NOT EXISTS (SELECT 1 FROM {} AS p WHERE {})",
            qualified(&self.ep.schema, &child.name),
            not_null.join(" AND "),
            qualified(&self.ep.schema, &parent.name),
            join.join(" AND ")
        );
        Ok(self.rows(&sql, vec![])?.first().map(|r| int(r, 0)).unwrap_or(0) as u64)
    }

    fn query_scalar(&mut self, sql: &str) -> Result<Value> {
        let ctx = self.ctx();
        scalar(&mut self.conn, sql, &ctx)
    }

    fn reconnect(&mut self) -> Result<()> {
        self.conn = open(&self.ep, false)?;
        Ok(())
    }
}

fn blake3_hex(b: &[u8]) -> String {
    blake3::hash(b).to_hex().to_string()
}
