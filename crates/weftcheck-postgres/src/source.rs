//! The source side: read-only sessions, keyset paging, snapshot scans.

use crate::catalog::{self, Casts};
use crate::{connect, ident, invariant_sql, pg_error, pg_text, qualified};
use postgres::fallible_iterator::FallibleIterator;
use postgres::types::ToSql;
use postgres::{Client, Row};
use weftcheck_core::adapter::{RowSink, Source};
use weftcheck_core::model::value::parse_text;
use weftcheck_core::model::{Dataset, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::Endpoint;
use weftcheck_core::{Error, Result};

pub struct PgSource {
    client: Client,
    ep: Endpoint,
    casts: Casts,
}

impl PgSource {
    /// Connects with every transaction read-only (`default_transaction_read_only`).
    pub fn connect(ep: &Endpoint) -> Result<Self> {
        Ok(PgSource {
            client: connect(ep, true)?,
            ep: ep.clone(),
            casts: Casts::new(),
        })
    }

    fn ctx(&self) -> String {
        format!("source {}", self.ep.describe())
    }

    fn key_cast(&self, t: &TargetPlan, i: usize) -> String {
        let c = &t.source.columns[i];
        self.casts
            .get(&(t.source.name.clone(), c.name.clone()))
            .cloned()
            .unwrap_or_else(|| c.native.clone())
    }

    /// `SELECT <reads as text> FROM <table> AS s WHERE <bounds> ORDER BY <key>`, with its parameters.
    fn select(&self, t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>) -> (String, Vec<Option<String>>) {
        // Projections are aliased, and ORDER BY names table-qualified columns: an unqualified `ORDER BY id` would
        // resolve to the output column `id::text` and page in text order (found by the Phase 0 probe).
        let cols: Vec<String> = t
            .reads
            .iter()
            .enumerate()
            .map(|(n, &i)| format!("s.{}::text AS c{n}", ident(&t.source.columns[i].name)))
            .collect();
        let key: Vec<String> = t
            .source_key
            .iter()
            .map(|&i| format!("s.{}", ident(&t.source.columns[i].name)))
            .collect();
        let key_row = format!("({})", key.join(", "));
        let mut params = Vec::new();
        let bound = |vals: &[Value], params: &mut Vec<Option<String>>| -> String {
            let ph: Vec<String> = t
                .source_key
                .iter()
                .zip(vals)
                .map(|(&i, v)| {
                    params.push(pg_text(v));
                    format!("${}::text::{}", params.len(), self.key_cast(t, i))
                })
                .collect();
            format!("({})", ph.join(", "))
        };
        let mut cond = Vec::new();
        if let Some(l) = low {
            cond.push(format!("{key_row} > {}", bound(l, &mut params)));
        }
        if let Some(h) = high {
            cond.push(format!("{key_row} <= {}", bound(h, &mut params)));
        }
        let mut sql = format!(
            "SELECT {} FROM {} AS s",
            cols.join(", "),
            qualified(&self.ep.schema, &t.source.name)
        );
        if !cond.is_empty() {
            sql.push_str(&format!(" WHERE {}", cond.join(" AND ")));
        }
        sql.push_str(&format!(" ORDER BY {}", key.join(", ")));
        (sql, params)
    }

    fn decode(t: &TargetPlan, r: &Row) -> Result<Vec<Value>> {
        let mut row = vec![Value::Null; t.source.columns.len()];
        for (n, &i) in t.reads.iter().enumerate() {
            let c = &t.source.columns[i];
            if let Some(s) = r.get::<_, Option<String>>(n) {
                row[i] = parse_text(&s, &c.ty)
                    .ok_or_else(|| Error::database(format!("cannot read {}.{} as {}", t.source.name, c.name, c.ty)))?;
            }
        }
        Ok(row)
    }
}

fn refs(params: &[Option<String>]) -> Vec<&(dyn ToSql + Sync)> {
    params.iter().map(|p| p as &(dyn ToSql + Sync)).collect()
}

impl Source for PgSource {
    fn discover(&mut self) -> Result<Dataset> {
        let ctx = self.ctx();
        let (d, casts) = catalog::discover(&mut self.client, self.ep.engine, &self.ep.schema, &ctx)?;
        self.casts = casts;
        Ok(d)
    }

    fn page(&mut self, t: &TargetPlan, after: Option<&[Value]>, limit: usize) -> Result<Vec<Vec<Value>>> {
        let (mut sql, params) = self.select(t, after, None);
        sql.push_str(&format!(" LIMIT {limit}"));
        let ctx = self.ctx();
        let rows = self.client.query(&sql, &refs(&params)).map_err(|e| pg_error(e, &ctx))?;
        rows.iter().map(|r| Self::decode(t, r)).collect()
    }

    fn key_is_unique(&mut self, t: &TargetPlan) -> Result<bool> {
        let key: Vec<String> = t.source_key.iter().map(|&i| ident(&t.source.columns[i].name)).collect();
        let sql = format!(
            "SELECT NOT EXISTS (SELECT 1 FROM {} GROUP BY {} HAVING count(*) > 1)",
            qualified(&self.ep.schema, &t.source.name),
            key.join(", ")
        );
        let ctx = self.ctx();
        Ok(self.client.query_one(&sql, &[]).map_err(|e| pg_error(e, &ctx))?.get(0))
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        let ctx = self.ctx();
        self.client
            .batch_execute("START TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .map_err(|e| pg_error(e, &ctx))
    }

    fn end_snapshot(&mut self) -> Result<()> {
        let ctx = self.ctx();
        self.client.batch_execute("COMMIT").map_err(|e| pg_error(e, &ctx))
    }

    fn scan(&mut self, t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>, sink: RowSink) -> Result<()> {
        let (sql, params) = self.select(t, low, high);
        let ctx = self.ctx();
        let mut it = self
            .client
            .query_raw(&sql, params.iter())
            .map_err(|e| pg_error(e, &ctx))?;
        while let Some(r) = it.next().map_err(|e| pg_error(e, &ctx))? {
            sink(Self::decode(t, &r)?)?;
        }
        Ok(())
    }

    fn query_scalar(&mut self, sql: &str) -> Result<Value> {
        let ctx = self.ctx();
        scalar(&mut self.client, sql, &ctx)
    }

    fn reconnect(&mut self) -> Result<()> {
        self.client = connect(&self.ep, true)?;
        Ok(())
    }
}

/// Runs an invariant query (exactly one row, one column) and reads its value through its result type.
pub(crate) fn scalar(client: &mut Client, sql: &str, ctx: &str) -> Result<Value> {
    let q = invariant_sql(sql)?;
    let stmt = client.prepare(&q).map_err(|e| pg_error(e, ctx))?;
    let Some(col) = stmt.columns().first() else {
        return Err(Error::precondition("an invariant query must return one column"));
    };
    let ty = catalog::canonical(col.type_().name(), "b", "", -1, None);
    let wrapped = format!("SELECT q.x::text FROM ({q}) AS q(x)");
    let rows = client.query(wrapped.as_str(), &[]).map_err(|e| pg_error(e, ctx))?;
    if rows.len() != 1 {
        return Err(Error::precondition(format!(
            "an invariant query must return one row, it returned {}",
            rows.len()
        )));
    }
    Ok(match rows[0].get::<_, Option<String>>(0) {
        None => Value::Null,
        // Unmodelled result types are compared by their text.
        Some(s) => parse_text(&s, &ty).unwrap_or(Value::Text(s)),
    })
}
