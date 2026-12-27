//! The destination side: guarded statements, batch writes in one transaction with their ledger record, the ledger,
//! the migration lock, snapshot reads.

use crate::catalog::{self, Casts};
use crate::{connect, guard, ident, pg_error, pg_text, qualified};
use postgres::fallible_iterator::FallibleIterator;
use postgres::types::ToSql;
use postgres::{Client, Row};
use weftcheck_core::adapter::{BatchRecord, Destination, EventRecord, Reject, RowSink, RunRecord};
use weftcheck_core::model::value::parse_text;
use weftcheck_core::model::{Dataset, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::Endpoint;
use weftcheck_core::{Error, Result};

pub const LEDGER_FORMAT: i32 = 1;

pub struct PgDestination {
    client: Client,
    ep: Endpoint,
    casts: Casts,
    /// CockroachDB: the connection whose open transaction holds the run lock (see `row_lock`).
    lock_client: Option<Client>,
}

fn json_key(k: &[String]) -> String {
    serde_json::to_string(k).expect("strings serialize")
}

fn parse_key(s: &str) -> Result<Vec<String>> {
    serde_json::from_str(s).map_err(|_| Error::ledger("a key in the ledger is not a JSON array of strings"))
}

impl PgDestination {
    pub fn connect(ep: &Endpoint) -> Result<Self> {
        let mut client = connect(ep, false)?;
        // YugabyteDB: the run lock is an advisory lock, which the server refuses when its flag is off. The setting
        // yb_enable_advisory_locks does not follow the server flag (lab run 52034595229), so a lock is tried instead:
        // a transaction-level one, released when this statement ends.
        if ep.engine == weftcheck_core::model::Engine::Yugabyte
            && let Err(e) = client.query_one(
                "SELECT pg_try_advisory_xact_lock(hashtextextended('weftcheck:probe', 0))",
                &[],
            )
        {
            // Only the server's refusal is diagnosed as one; anything else (a lost connection, a retryable conflict)
            // keeps its usual kind. Lab run 52035146797: "advisory locks are disabled".
            let Some(db) = e
                .as_db_error()
                .filter(|d| d.message().contains("advisory locks are disabled"))
            else {
                return Err(pg_error(e, &format!("destination {}", ep.describe())));
            };
            return Err(Error::precondition(format!(
                "destination {}: this YugabyteDB server refuses advisory locks ({})",
                ep.describe(),
                db.message()
            ))
            .with_hint("the run lock needs them: start the server with ysql_yb_enable_advisory_locks=true"));
        }
        Ok(PgDestination {
            client,
            ep: ep.clone(),
            casts: Casts::new(),
            lock_client: None,
        })
    }

    /// CockroachDB's advisory-lock functions succeed without locking, so the run lock is a row lock: a second
    /// connection keeps a transaction open holding `FOR UPDATE NOWAIT` on the ledger's lock row. Another process gets
    /// "lock not available" at once; when this process ends, its connection closes and CockroachDB aborts the
    /// transaction, releasing the lock.
    fn row_lock(&mut self) -> Result<()> {
        if let Some(c) = self.lock_client.as_mut()
            && c.simple_query("SELECT 1").is_ok()
        {
            return Ok(());
        }
        self.lock_client = None;
        let ctx = self.ctx();
        let s = ident(&self.ep.ledger_schema);
        let mut c = connect(&self.ep, false)?;
        // Nothing here may wait for the holder: NOWAIT on the row, and a lock timeout for the insert of a missing row.
        for sql in [
            format!("CREATE SCHEMA IF NOT EXISTS {s}"),
            format!("CREATE TABLE IF NOT EXISTS {s}.run_lock (name text PRIMARY KEY)"),
            "SET lock_timeout = '2s'".to_string(),
        ] {
            guard(&sql)?;
            c.batch_execute(&sql).map_err(|e| pg_error(e, &ctx))?;
        }
        let take = format!("SELECT name FROM {s}.run_lock WHERE name = 'migration' FOR UPDATE NOWAIT");
        let create = format!("INSERT INTO {s}.run_lock (name) VALUES ('migration')");
        guard(&take)?;
        guard(&create)?;
        use postgres::error::SqlState;
        let contended = |e: &postgres::Error| {
            e.code().is_some_and(|c| {
                [
                    SqlState::LOCK_NOT_AVAILABLE,
                    SqlState::UNIQUE_VIOLATION,
                    SqlState::T_R_SERIALIZATION_FAILURE,
                ]
                .contains(c)
            })
        };
        // A crashed predecessor's transaction stays until CockroachDB notices its heartbeat stopped: wait up to 10 s.
        for attempt in 0..40 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            c.batch_execute("BEGIN").map_err(|e| pg_error(e, &ctx))?;
            let held = match c.query(&take, &[]) {
                Ok(rows) if rows.is_empty() => c.execute(&create, &[]).map(|_| ()),
                Ok(_) => Ok(()),
                Err(e) => Err(e),
            };
            match held {
                Ok(()) => {
                    self.lock_client = Some(c);
                    return Ok(());
                }
                Err(e) if contended(&e) => c.batch_execute("ROLLBACK").map_err(|e| pg_error(e, &ctx))?,
                Err(e) => return Err(pg_error(e, &ctx)),
            }
        }
        Err(
            Error::precondition("another Weftcheck process is running against this destination").with_hint(
                "the lock is a row lock held by that process's open transaction: it is released when that process ends",
            ),
        )
    }

    fn ctx(&self) -> String {
        format!("destination {}", self.ep.describe())
    }

    fn ledger(&self, table: &str) -> String {
        qualified(&self.ep.ledger_schema, table)
    }

    fn query(&mut self, sql: &str, params: &[&(dyn ToSql + Sync)]) -> Result<Vec<Row>> {
        guard(sql)?;
        let ctx = self.ctx();
        self.client.query(sql, params).map_err(|e| pg_error(e, &ctx))
    }

    fn execute(&mut self, sql: &str, params: &[&(dyn ToSql + Sync)]) -> Result<u64> {
        guard(sql)?;
        let ctx = self.ctx();
        self.client.execute(sql, params).map_err(|e| pg_error(e, &ctx))
    }

    fn batch(&mut self, sql: &str) -> Result<()> {
        for stmt in sql.split(";\n").filter(|s| !s.trim().is_empty()) {
            guard(stmt)?;
        }
        let ctx = self.ctx();
        self.client.batch_execute(sql).map_err(|e| pg_error(e, &ctx))
    }

    fn ledger_exists(&mut self) -> Result<bool> {
        let name = format!("{}.runs", ident(&self.ep.ledger_schema));
        Ok(self.query("SELECT to_regclass($1) IS NOT NULL", &[&name])?[0].get(0))
    }

    fn select_columns(t: &TargetPlan, alias: &str) -> String {
        t.columns
            .iter()
            .map(|c| format!("{alias}.{}::text", ident(&c.name)))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl Destination for PgDestination {
    fn discover(&mut self) -> Result<Dataset> {
        let ctx = self.ctx();
        let (d, casts) = catalog::discover(&mut self.client, self.ep.engine, &self.ep.schema, &ctx)?;
        self.casts = casts;
        Ok(d)
    }

    fn lock(&mut self) -> Result<()> {
        if self.ep.engine == weftcheck_core::model::Engine::Cockroach {
            return self.row_lock();
        }
        let key = format!("weftcheck:{}", self.ep.ledger_schema);
        // A crashed predecessor's backend can hold the lock for a moment after its client died: wait up to 5 s.
        let mut got = false;
        for attempt in 0..20 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            got = self.query("SELECT pg_try_advisory_lock(hashtextextended($1, 0))", &[&key])?[0].get(0);
            if got {
                break;
            }
        }
        if got {
            Ok(())
        } else {
            Err(
                Error::precondition("another Weftcheck process is running against this destination")
                    .with_hint("the lock is a session advisory lock: it is released when that process ends"),
            )
        }
    }

    fn ensure_ledger(&mut self) -> Result<()> {
        let s = ident(&self.ep.ledger_schema);
        let ddl = format!(
            "CREATE SCHEMA IF NOT EXISTS {s};
CREATE TABLE IF NOT EXISTS {s}.ledger_meta (format integer NOT NULL, created_at timestamptz NOT NULL DEFAULT now());
CREATE TABLE IF NOT EXISTS {s}.runs (run_id text PRIMARY KEY, created_at timestamptz NOT NULL DEFAULT clock_timestamp(), \
spec_hash text NOT NULL, plan_hash text NOT NULL, spec_text text NOT NULL, tool_version text NOT NULL, \
source text NOT NULL, destination text NOT NULL, fingerprint_key text NOT NULL);
CREATE TABLE IF NOT EXISTS {s}.run_events (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
run_id text NOT NULL REFERENCES {s}.runs, at timestamptz NOT NULL DEFAULT clock_timestamp(), event text NOT NULL, \
target text, detail text NOT NULL);
CREATE TABLE IF NOT EXISTS {s}.batches (run_id text NOT NULL REFERENCES {s}.runs, target text NOT NULL, seq bigint NOT NULL, \
low_key jsonb, high_key jsonb NOT NULL, rows_read bigint NOT NULL, rows_written bigint NOT NULL, rows_filtered bigint NOT NULL, \
rows_rejected bigint NOT NULL, fingerprint text NOT NULL, committed_at timestamptz NOT NULL DEFAULT clock_timestamp(), \
PRIMARY KEY (run_id, target, seq));
CREATE TABLE IF NOT EXISTS {s}.rejects (run_id text NOT NULL, target text NOT NULL, seq bigint NOT NULL, source_key jsonb NOT NULL, \
message text NOT NULL, FOREIGN KEY (run_id, target, seq) REFERENCES {s}.batches);
CREATE TABLE IF NOT EXISTS {s}.verifications (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
run_id text NOT NULL REFERENCES {s}.runs, at timestamptz NOT NULL DEFAULT clock_timestamp(), outcome text NOT NULL, report jsonb NOT NULL);
INSERT INTO {s}.ledger_meta (format) SELECT {LEDGER_FORMAT} WHERE NOT EXISTS (SELECT 1 FROM {s}.ledger_meta)"
        );
        if self.ep.engine == weftcheck_core::model::Engine::Yugabyte {
            // YugabyteDB aborts DDL that races with DDL in any other database (SQLSTATE 40001, seen in CI) and
            // retries only single statements itself. Every statement here is idempotent, so each is sent alone and
            // retried a bounded number of times.
            for stmt in ddl.split(";\n") {
                guard(stmt)?;
                let mut attempt = 0;
                loop {
                    match self.client.batch_execute(stmt) {
                        Ok(()) => break,
                        Err(e)
                            if attempt < 20
                                && e.code() == Some(&postgres::error::SqlState::T_R_SERIALIZATION_FAILURE) =>
                        {
                            attempt += 1;
                            std::thread::sleep(std::time::Duration::from_millis(100 * attempt));
                        }
                        Err(e) => return Err(pg_error(e, &self.ctx())),
                    }
                }
            }
        } else {
            self.batch(&ddl)?;
        }
        let formats: Vec<i32> = self
            .query(&format!("SELECT format::int4 FROM {s}.ledger_meta"), &[])?
            .iter()
            .map(|r| r.get(0))
            .collect();
        if formats != [LEDGER_FORMAT] {
            return Err(Error::ledger(format!(
                "ledger {} has format {formats:?}; this Weftcheck reads format {LEDGER_FORMAT}",
                self.ep.ledger_schema
            )));
        }
        Ok(())
    }

    fn runs(&mut self) -> Result<Vec<RunRecord>> {
        if !self.ledger_exists()? {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT run_id, created_at::text, spec_hash, plan_hash, spec_text, tool_version, source, destination, fingerprint_key \
             FROM {} ORDER BY created_at, run_id",
            self.ledger("runs")
        );
        Ok(self
            .query(&sql, &[])?
            .iter()
            .map(|r| RunRecord {
                run_id: r.get(0),
                created_at: r.get(1),
                spec_hash: r.get(2),
                plan_hash: r.get(3),
                spec_text: r.get(4),
                tool_version: r.get(5),
                source: r.get(6),
                destination: r.get(7),
                fingerprint_key: r.get(8),
            })
            .collect())
    }

    fn events(&mut self, run_id: &str) -> Result<Vec<EventRecord>> {
        let sql = format!(
            "SELECT run_id, at::text, event, target, detail FROM {} WHERE run_id = $1 ORDER BY id",
            self.ledger("run_events")
        );
        Ok(self
            .query(&sql, &[&run_id])?
            .iter()
            .map(|r| EventRecord {
                run_id: r.get(0),
                at: r.get(1),
                event: r.get(2),
                target: r.get(3),
                detail: r.get(4),
            })
            .collect())
    }

    fn batches(&mut self, run_id: &str, target: &str) -> Result<Vec<BatchRecord>> {
        let sql = format!(
            "SELECT seq, low_key::text, high_key::text, rows_read, rows_written, rows_filtered, rows_rejected, fingerprint \
             FROM {} WHERE run_id = $1 AND target = $2 ORDER BY seq",
            self.ledger("batches")
        );
        self.query(&sql, &[&run_id, &target])?
            .iter()
            .map(|r| {
                Ok(BatchRecord {
                    run_id: run_id.into(),
                    target: target.into(),
                    seq: r.get(0),
                    low: r.get::<_, Option<String>>(1).map(|s| parse_key(&s)).transpose()?,
                    high: parse_key(&r.get::<_, String>(2))?,
                    read: r.get(3),
                    written: r.get(4),
                    filtered: r.get(5),
                    rejected: r.get(6),
                    fingerprint: r.get(7),
                })
            })
            .collect()
    }

    fn rejected_keys(&mut self, run_id: &str, target: &str) -> Result<Vec<Vec<String>>> {
        let sql = format!(
            "SELECT source_key::text FROM {} WHERE run_id = $1 AND target = $2",
            self.ledger("rejects")
        );
        self.query(&sql, &[&run_id, &target])?
            .iter()
            .map(|r| parse_key(&r.get::<_, String>(0)))
            .collect()
    }

    fn create_run(&mut self, r: &RunRecord) -> Result<()> {
        let sql = format!(
            "INSERT INTO {} (run_id, spec_hash, plan_hash, spec_text, tool_version, source, destination, fingerprint_key) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            self.ledger("runs")
        );
        self.execute(
            &sql,
            &[
                &r.run_id,
                &r.spec_hash,
                &r.plan_hash,
                &r.spec_text,
                &r.tool_version,
                &r.source,
                &r.destination,
                &r.fingerprint_key,
            ],
        )?;
        Ok(())
    }

    fn append_event(&mut self, e: &EventRecord) -> Result<()> {
        let sql = format!(
            "INSERT INTO {} (run_id, event, target, detail) VALUES ($1, $2, $3, $4)",
            self.ledger("run_events")
        );
        self.execute(&sql, &[&e.run_id, &e.event, &e.target, &e.detail])?;
        Ok(())
    }

    fn append_verification(&mut self, run_id: &str, outcome: &str, report_json: &str) -> Result<()> {
        let sql = format!(
            "INSERT INTO {} (run_id, outcome, report) VALUES ($1, $2, $3::text::jsonb)",
            self.ledger("verifications")
        );
        self.execute(&sql, &[&run_id, &outcome, &report_json])?;
        Ok(())
    }

    fn is_empty(&mut self, table: &str) -> Result<bool> {
        let sql = format!(
            "SELECT NOT EXISTS (SELECT 1 FROM {})",
            qualified(&self.ep.schema, table)
        );
        Ok(self.query(&sql, &[])?[0].get(0))
    }

    fn write_batch(&mut self, t: &TargetPlan, rows: &[Vec<Value>], rejects: &[Reject], b: &BatchRecord) -> Result<()> {
        // One array of text per column; NULL elements are SQL NULLs.
        let arrays: Vec<Vec<Option<String>>> = (0..t.columns.len())
            .map(|i| rows.iter().map(|r| pg_text(&r[i])).collect())
            .collect();
        let names: Vec<String> = t.columns.iter().map(|c| ident(&c.name)).collect();
        let casts: Vec<String> = t
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let cast = self
                    .casts
                    .get(&(t.name.clone(), c.name.clone()))
                    .cloned()
                    .unwrap_or_else(|| c.column.native.clone());
                format!("u.c{i}::{cast}")
            })
            .collect();
        let unnest: Vec<String> = (1..=t.columns.len()).map(|i| format!("${i}::text[]")).collect();
        let aliases: Vec<String> = (0..t.columns.len()).map(|i| format!("c{i}")).collect();
        let insert = format!(
            "INSERT INTO {} ({}){} SELECT {} FROM unnest({}) AS u({})",
            qualified(&self.ep.schema, &t.name),
            names.join(", "),
            if t.overriding_system_value {
                " OVERRIDING SYSTEM VALUE"
            } else {
                ""
            },
            casts.join(", "),
            unnest.join(", "),
            aliases.join(", ")
        );
        let batch_sql = format!(
            "INSERT INTO {} (run_id, target, seq, low_key, high_key, rows_read, rows_written, rows_filtered, rows_rejected, fingerprint) \
             VALUES ($1, $2, $3, $4::text::jsonb, $5::text::jsonb, $6, $7, $8, $9, $10)",
            self.ledger("batches")
        );
        let reject_sql = format!(
            "INSERT INTO {} (run_id, target, seq, source_key, message) SELECT $1, $2, $3, k::jsonb, m FROM unnest($4::text[], $5::text[]) AS r(k, m)",
            self.ledger("rejects")
        );
        for s in [&insert, &batch_sql, &reject_sql] {
            guard(s)?;
        }
        let ctx = self.ctx();
        let err = |e| pg_error(e, &ctx);
        let mut tx = self.client.transaction().map_err(err)?;
        if !rows.is_empty() {
            let params: Vec<&(dyn ToSql + Sync)> = arrays.iter().map(|a| a as &(dyn ToSql + Sync)).collect();
            tx.execute(insert.as_str(), &params)
                .map_err(|e| pg_error(e, &format!("{ctx}, table {}", t.name)))?;
        }
        let low = b.low.as_deref().map(json_key);
        tx.execute(
            batch_sql.as_str(),
            &[
                &b.run_id,
                &b.target,
                &b.seq,
                &low,
                &json_key(&b.high),
                &b.read,
                &b.written,
                &b.filtered,
                &b.rejected,
                &b.fingerprint,
            ],
        )
        .map_err(|e| pg_error(e, &ctx))?;
        if !rejects.is_empty() {
            let keys: Vec<String> = rejects.iter().map(|r| json_key(&r.key)).collect();
            let msgs: Vec<String> = rejects.iter().map(|r| r.message.clone()).collect();
            tx.execute(reject_sql.as_str(), &[&b.run_id, &b.target, &b.seq, &keys, &msgs])
                .map_err(|e| pg_error(e, &ctx))?;
        }
        tx.commit().map_err(|e| pg_error(e, &ctx))
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        self.batch(crate::snapshot_sql(self.ep.engine))
    }

    fn end_snapshot(&mut self) -> Result<()> {
        self.batch("COMMIT")
    }

    fn scan(&mut self, t: &TargetPlan, sink: RowSink) -> Result<()> {
        let sql = format!(
            "SELECT {} FROM {} AS d",
            Self::select_columns(t, "d"),
            qualified(&self.ep.schema, &t.name)
        );
        guard(&sql)?;
        let ctx = self.ctx();
        let no_params: [&str; 0] = [];
        let mut it = self
            .client
            .query_raw(sql.as_str(), no_params)
            .map_err(|e| pg_error(e, &ctx))?;
        while let Some(r) = it.next().map_err(|e| pg_error(e, &ctx))? {
            let mut row = Vec::with_capacity(t.columns.len());
            for (i, c) in t.columns.iter().enumerate() {
                row.push(match r.get::<_, Option<String>>(i) {
                    None => Value::Null,
                    Some(s) => parse_text(&s, &c.column.ty).ok_or_else(|| {
                        Error::database(format!("cannot read {}.{} as {}", t.name, c.name, c.column.ty))
                    })?,
                });
            }
            sink(row)?;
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
            qualified(&self.ep.schema, &child.name),
            not_null.join(" AND "),
            qualified(&self.ep.schema, &parent.name),
            join.join(" AND ")
        );
        Ok(self.query(&sql, &[])?[0].get::<_, i64>(0) as u64)
    }

    fn query_scalar(&mut self, sql: &str) -> Result<Value> {
        let ctx = self.ctx();
        crate::source::scalar(&mut self.client, sql, &ctx)
    }

    fn reconnect(&mut self) -> Result<()> {
        self.client = connect(&self.ep, false)?;
        Ok(())
    }
}
