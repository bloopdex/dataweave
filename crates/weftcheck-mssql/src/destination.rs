//! The destination side: guarded statements, batch writes in one transaction with their ledger record, the ledger,
//! the session app lock, snapshot-isolation reads.

use crate::catalog::{self, Casts};
use crate::source::{cast_to, read_expr, scalar};
use crate::{Session, connect, ddl_guard, decode, guard, ident, qualified, write_text};
use tiberius::ColumnData;
use weftcheck_core::adapter::{BatchRecord, Destination, EventRecord, Reject, RowSink, RunRecord};
use weftcheck_core::model::{Dataset, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::Endpoint;
use weftcheck_core::{Error, Result};

pub const LEDGER_FORMAT: i64 = 1;

pub struct MssqlDestination {
    s: Session,
    ep: Endpoint,
    casts: Casts,
}

fn json_key(k: &[String]) -> String {
    serde_json::to_string(k).expect("strings serialize")
}

fn parse_key(s: &str) -> Result<Vec<String>> {
    serde_json::from_str(s).map_err(|_| Error::ledger("a key in the ledger is not a JSON array of strings"))
}

/// An N'…' literal.
fn literal(s: &str) -> String {
    format!("N'{}'", s.replace('\'', "''"))
}

fn text(c: &ColumnData<'static>) -> Option<String> {
    match c {
        ColumnData::String(Some(s)) => Some(s.to_string()),
        _ => None,
    }
}

fn int(c: &ColumnData<'static>) -> i64 {
    match c {
        ColumnData::I64(Some(v)) => *v,
        ColumnData::I32(Some(v)) => i64::from(*v),
        _ => 0,
    }
}

impl MssqlDestination {
    pub fn connect(ep: &Endpoint) -> Result<Self> {
        Ok(MssqlDestination {
            s: connect(ep)?,
            ep: ep.clone(),
            casts: Casts::new(),
        })
    }

    fn ctx(&self) -> String {
        format!("destination {}", self.ep.describe())
    }

    fn ledger(&self, table: &str) -> String {
        qualified(&self.ep.ledger_schema, table)
    }

    fn rows(&mut self, sql: &str, params: &[Option<String>]) -> Result<Vec<Vec<ColumnData<'static>>>> {
        guard(sql)?;
        let ctx = self.ctx();
        self.s.rows(sql, params, &ctx)
    }

    fn execute(&mut self, sql: &str, params: &[Option<String>]) -> Result<u64> {
        guard(sql)?;
        let ctx = self.ctx();
        self.s.execute(sql, params, &ctx)
    }

    fn simple(&mut self, sql: &str) -> Result<()> {
        ddl_guard(sql)?;
        let ctx = self.ctx();
        self.s.simple(sql, &ctx)
    }

    fn flag(&mut self, sql: &str, params: &[Option<String>]) -> Result<bool> {
        Ok(matches!(
            self.rows(sql, params)?.first().and_then(|r| r.first()),
            Some(ColumnData::Bit(Some(true)))
        ))
    }

    fn ledger_exists(&mut self) -> Result<bool> {
        let name = Some(self.ledger("runs"));
        self.flag(
            "SELECT CAST(CASE WHEN OBJECT_ID(@P1) IS NULL THEN 0 ELSE 1 END AS bit)",
            &[name],
        )
    }

    fn insert_batch(&mut self, t: &TargetPlan, rows: &[Vec<Value>], rejects: &[Reject], b: &BatchRecord) -> Result<()> {
        let table = qualified(&self.ep.schema, &t.name);
        if !rows.is_empty() {
            let doc: Vec<Vec<Option<String>>> = rows.iter().map(|r| r.iter().map(write_text).collect()).collect();
            let names: Vec<String> = t.columns.iter().map(|c| ident(&c.name)).collect();
            let with: Vec<String> = (0..t.columns.len())
                .map(|i| format!("c{i} nvarchar(max) '$[{i}]'"))
                .collect();
            let values: Vec<String> = t
                .columns
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let cast = self
                        .casts
                        .get(&(t.name.clone(), c.name.clone()))
                        .cloned()
                        .unwrap_or_else(|| c.column.native.clone());
                    cast_to(&format!("j.c{i}"), &cast)
                })
                .collect();
            let insert = format!(
                "INSERT INTO {table} ({}) SELECT {} FROM OPENJSON(@P1) WITH ({}) AS j",
                names.join(", "),
                values.join(", "),
                with.join(", ")
            );
            guard(&insert)?;
            let ctx = format!("{}, table {}", self.ctx(), t.name);
            self.s.execute(
                &insert,
                &[Some(serde_json::to_string(&doc).expect("text serializes"))],
                &ctx,
            )?;
        }
        let batch_sql = format!(
            "INSERT INTO {} (run_id, target, seq, low_key, high_key, rows_read, rows_written, rows_filtered, rows_rejected, fingerprint) \
             VALUES (@P1, @P2, CAST(@P3 AS bigint), @P4, @P5, CAST(@P6 AS bigint), CAST(@P7 AS bigint), CAST(@P8 AS bigint), \
             CAST(@P9 AS bigint), @P10)",
            self.ledger("batches")
        );
        self.execute(
            &batch_sql,
            &[
                Some(b.run_id.clone()),
                Some(b.target.clone()),
                Some(b.seq.to_string()),
                b.low.as_deref().map(json_key),
                Some(json_key(&b.high)),
                Some(b.read.to_string()),
                Some(b.written.to_string()),
                Some(b.filtered.to_string()),
                Some(b.rejected.to_string()),
                Some(b.fingerprint.clone()),
            ],
        )?;
        if !rejects.is_empty() {
            let doc: Vec<[String; 2]> = rejects.iter().map(|r| [json_key(&r.key), r.message.clone()]).collect();
            let sql = format!(
                "INSERT INTO {} (run_id, target, seq, source_key, message) SELECT @P1, @P2, CAST(@P3 AS bigint), j.k, j.m \
                 FROM OPENJSON(@P4) WITH (k nvarchar(max) '$[0]', m nvarchar(max) '$[1]') AS j",
                self.ledger("rejects")
            );
            self.execute(
                &sql,
                &[
                    Some(b.run_id.clone()),
                    Some(b.target.clone()),
                    Some(b.seq.to_string()),
                    Some(serde_json::to_string(&doc).expect("text serializes")),
                ],
            )?;
        }
        Ok(())
    }
}

impl Destination for MssqlDestination {
    fn discover(&mut self) -> Result<Dataset> {
        let ctx = self.ctx();
        let (d, casts) = catalog::discover(&mut self.s, &self.ep.schema, &ctx)?;
        self.casts = casts;
        Ok(d)
    }

    fn lock(&mut self) -> Result<()> {
        let sql = "DECLARE @r int; EXEC @r = sp_getapplock @Resource = @P1, @LockMode = 'Exclusive', \
                   @LockOwner = 'Session', @LockTimeout = 5000; SELECT @r";
        ddl_guard(sql)?;
        let ctx = self.ctx();
        let resource = Some(format!("weftcheck:{}", self.ep.ledger_schema));
        let r = self.s.rows(sql, &[resource], &ctx)?;
        if r.first().and_then(|r| r.first()).is_some_and(|c| int(c) >= 0) {
            Ok(())
        } else {
            Err(
                Error::precondition("another Weftcheck process is running against this destination").with_hint(
                    "the lock is a session application lock (sp_getapplock): it is released when that process ends",
                ),
            )
        }
    }

    fn ensure_ledger(&mut self) -> Result<()> {
        let name = &self.ep.ledger_schema.clone();
        let s = ident(name);
        let table = |t: &str, body: &str| {
            format!(
                "IF OBJECT_ID({}) IS NULL CREATE TABLE {s}.{} ({body})",
                literal(&format!("{s}.{}", ident(t))),
                ident(t)
            )
        };
        let runs = format!("{s}.[runs]");
        let batches = format!("{s}.[batches]");
        let ddl = [
            format!(
                "IF SCHEMA_ID({}) IS NULL EXEC({})",
                literal(name),
                literal(&format!("CREATE SCHEMA {s}"))
            ),
            table(
                "ledger_meta",
                "format int NOT NULL, created_at datetime2(7) NOT NULL DEFAULT SYSUTCDATETIME()",
            ),
            table(
                "runs",
                "run_id nvarchar(100) PRIMARY KEY, created_at datetime2(7) NOT NULL DEFAULT SYSUTCDATETIME(), \
                 spec_hash nvarchar(200) NOT NULL, plan_hash nvarchar(200) NOT NULL, spec_text nvarchar(max) NOT NULL, \
                 tool_version nvarchar(100) NOT NULL, source nvarchar(max) NOT NULL, destination nvarchar(max) NOT NULL, \
                 fingerprint_key nvarchar(200) NOT NULL",
            ),
            table(
                "run_events",
                &format!(
                    "id bigint IDENTITY PRIMARY KEY, run_id nvarchar(100) NOT NULL REFERENCES {runs}, \
                     at datetime2(7) NOT NULL DEFAULT SYSUTCDATETIME(), event nvarchar(100) NOT NULL, target nvarchar(300) NULL, \
                     detail nvarchar(max) NOT NULL"
                ),
            ),
            table(
                "batches",
                &format!(
                    "run_id nvarchar(100) NOT NULL REFERENCES {runs}, target nvarchar(300) NOT NULL, seq bigint NOT NULL, \
                     low_key nvarchar(max) NULL, high_key nvarchar(max) NOT NULL, rows_read bigint NOT NULL, \
                     rows_written bigint NOT NULL, rows_filtered bigint NOT NULL, rows_rejected bigint NOT NULL, \
                     fingerprint nvarchar(200) NOT NULL, committed_at datetime2(7) NOT NULL DEFAULT SYSUTCDATETIME(), \
                     PRIMARY KEY (run_id, target, seq)"
                ),
            ),
            table(
                "rejects",
                &format!(
                    "run_id nvarchar(100) NOT NULL, target nvarchar(300) NOT NULL, seq bigint NOT NULL, \
                     source_key nvarchar(max) NOT NULL, message nvarchar(max) NOT NULL, \
                     FOREIGN KEY (run_id, target, seq) REFERENCES {batches}"
                ),
            ),
            table(
                "verifications",
                &format!(
                    "id bigint IDENTITY PRIMARY KEY, run_id nvarchar(100) NOT NULL REFERENCES {runs}, \
                     at datetime2(7) NOT NULL DEFAULT SYSUTCDATETIME(), outcome nvarchar(50) NOT NULL, report nvarchar(max) NOT NULL"
                ),
            ),
            format!(
                "INSERT INTO {s}.[ledger_meta] (format) SELECT {LEDGER_FORMAT} WHERE NOT EXISTS (SELECT 1 FROM {s}.[ledger_meta])"
            ),
        ];
        for stmt in &ddl {
            self.simple(stmt)?;
        }
        let formats: Vec<i64> = self
            .rows(&format!("SELECT CAST(format AS bigint) FROM {s}.[ledger_meta]"), &[])?
            .iter()
            .map(|r| int(&r[0]))
            .collect();
        if formats != [LEDGER_FORMAT] {
            return Err(Error::ledger(format!(
                "ledger {name} has format {formats:?}; this Weftcheck reads format {LEDGER_FORMAT}"
            )));
        }
        Ok(())
    }

    fn runs(&mut self) -> Result<Vec<RunRecord>> {
        if !self.ledger_exists()? {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT run_id, CONVERT(nvarchar(40), created_at, 126), spec_hash, plan_hash, spec_text, tool_version, source, \
             destination, fingerprint_key FROM {} ORDER BY created_at, run_id",
            self.ledger("runs")
        );
        Ok(self
            .rows(&sql, &[])?
            .iter()
            .map(|r| {
                let t = |i: usize| text(&r[i]).unwrap_or_default();
                RunRecord {
                    run_id: t(0),
                    created_at: t(1),
                    spec_hash: t(2),
                    plan_hash: t(3),
                    spec_text: t(4),
                    tool_version: t(5),
                    source: t(6),
                    destination: t(7),
                    fingerprint_key: t(8),
                }
            })
            .collect())
    }

    fn events(&mut self, run_id: &str) -> Result<Vec<EventRecord>> {
        let sql = format!(
            "SELECT run_id, CONVERT(nvarchar(40), at, 126), event, target, detail FROM {} WHERE run_id = @P1 ORDER BY id",
            self.ledger("run_events")
        );
        Ok(self
            .rows(&sql, &[Some(run_id.into())])?
            .iter()
            .map(|r| EventRecord {
                run_id: text(&r[0]).unwrap_or_default(),
                at: text(&r[1]).unwrap_or_default(),
                event: text(&r[2]).unwrap_or_default(),
                target: text(&r[3]),
                detail: text(&r[4]).unwrap_or_default(),
            })
            .collect())
    }

    fn batches(&mut self, run_id: &str, target: &str) -> Result<Vec<BatchRecord>> {
        let sql = format!(
            "SELECT seq, low_key, high_key, rows_read, rows_written, rows_filtered, rows_rejected, fingerprint \
             FROM {} WHERE run_id = @P1 AND target = @P2 ORDER BY seq",
            self.ledger("batches")
        );
        self.rows(&sql, &[Some(run_id.into()), Some(target.into())])?
            .iter()
            .map(|r| {
                Ok(BatchRecord {
                    run_id: run_id.into(),
                    target: target.into(),
                    seq: int(&r[0]),
                    low: text(&r[1]).map(|s| parse_key(&s)).transpose()?,
                    high: parse_key(&text(&r[2]).unwrap_or_default())?,
                    read: int(&r[3]),
                    written: int(&r[4]),
                    filtered: int(&r[5]),
                    rejected: int(&r[6]),
                    fingerprint: text(&r[7]).unwrap_or_default(),
                })
            })
            .collect()
    }

    fn rejected_keys(&mut self, run_id: &str, target: &str) -> Result<Vec<Vec<String>>> {
        let sql = format!(
            "SELECT source_key FROM {} WHERE run_id = @P1 AND target = @P2",
            self.ledger("rejects")
        );
        self.rows(&sql, &[Some(run_id.into()), Some(target.into())])?
            .iter()
            .map(|r| parse_key(&text(&r[0]).unwrap_or_default()))
            .collect()
    }

    fn create_run(&mut self, r: &RunRecord) -> Result<()> {
        let sql = format!(
            "INSERT INTO {} (run_id, spec_hash, plan_hash, spec_text, tool_version, source, destination, fingerprint_key) \
             VALUES (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8)",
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
        ]
        .map(|s| Some(s.clone()));
        self.execute(&sql, &p)?;
        Ok(())
    }

    fn append_event(&mut self, e: &EventRecord) -> Result<()> {
        let sql = format!(
            "INSERT INTO {} (run_id, event, target, detail) VALUES (@P1, @P2, @P3, @P4)",
            self.ledger("run_events")
        );
        self.execute(
            &sql,
            &[
                Some(e.run_id.clone()),
                Some(e.event.clone()),
                e.target.clone(),
                Some(e.detail.clone()),
            ],
        )?;
        Ok(())
    }

    fn append_verification(&mut self, run_id: &str, outcome: &str, report_json: &str) -> Result<()> {
        let sql = format!(
            "INSERT INTO {} (run_id, outcome, report) VALUES (@P1, @P2, @P3)",
            self.ledger("verifications")
        );
        self.execute(
            &sql,
            &[Some(run_id.into()), Some(outcome.into()), Some(report_json.into())],
        )?;
        Ok(())
    }

    fn is_empty(&mut self, table: &str) -> Result<bool> {
        let sql = format!(
            "SELECT CAST(CASE WHEN EXISTS (SELECT 1 FROM {}) THEN 0 ELSE 1 END AS bit)",
            qualified(&self.ep.schema, table)
        );
        self.flag(&sql, &[])
    }

    fn write_batch(&mut self, t: &TargetPlan, rows: &[Vec<Value>], rejects: &[Reject], b: &BatchRecord) -> Result<()> {
        let identity = format!("SET IDENTITY_INSERT {}", qualified(&self.ep.schema, &t.name));
        self.simple("BEGIN TRANSACTION")?;
        if t.overriding_system_value {
            self.simple(&format!("{identity} ON"))?;
        }
        let result = self.insert_batch(t, rows, rejects, b);
        if t.overriding_system_value {
            // A session setting, not undone by ROLLBACK: always switched off again.
            let _ = self.simple(&format!("{identity} OFF"));
        }
        match result {
            Ok(()) => self.simple("COMMIT"),
            Err(e) => {
                let _ = self.simple("ROLLBACK");
                Err(e)
            }
        }
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        self.simple("SET TRANSACTION ISOLATION LEVEL SNAPSHOT; BEGIN TRANSACTION")
    }

    fn end_snapshot(&mut self) -> Result<()> {
        self.simple("COMMIT; SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
    }

    fn scan(&mut self, t: &TargetPlan, sink: RowSink) -> Result<()> {
        let cols: Vec<String> = t.columns.iter().map(|c| read_expr("d", &c.column)).collect();
        let sql = format!(
            "SELECT {} FROM {} AS d",
            cols.join(", "),
            qualified(&self.ep.schema, &t.name)
        );
        guard(&sql)?;
        let ctx = self.ctx();
        self.s.each(&sql, &[], &ctx, &mut |cells| {
            let mut row = Vec::with_capacity(t.columns.len());
            for (cell, c) in cells.into_iter().zip(&t.columns) {
                row.push(decode(cell, &c.column.ty, &|| format!("{}.{}", t.name, c.name))?);
            }
            sink(row)
        })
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
            "SELECT COUNT_BIG(*) FROM {} AS c WHERE {} AND NOT EXISTS (SELECT 1 FROM {} AS p WHERE {})",
            qualified(&self.ep.schema, &child.name),
            not_null.join(" AND "),
            qualified(&self.ep.schema, &parent.name),
            join.join(" AND ")
        );
        Ok(self.rows(&sql, &[])?.first().map(|r| int(&r[0])).unwrap_or(0) as u64)
    }

    fn query_scalar(&mut self, sql: &str) -> Result<Value> {
        let ctx = self.ctx();
        scalar(&mut self.s, sql, &ctx)
    }

    fn reconnect(&mut self) -> Result<()> {
        self.s = connect(&self.ep)?;
        Ok(())
    }
}
