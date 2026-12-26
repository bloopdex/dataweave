//! The source side: a read-only session, keyset paging, consistent-snapshot scans.

use crate::{
    catalog, connect, from_mysql, guard, ident, my_error, qualified, scalar, server_engine, start_snapshot, to_param,
};
use mysql::prelude::Queryable;
use mysql::{Conn, Row};
use weftcheck_core::adapter::{RowSink, Source};
use weftcheck_core::model::Engine;
use weftcheck_core::model::{Dataset, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::Endpoint;
use weftcheck_core::{Error, Result};

pub struct MysqlSource {
    conn: Conn,
    ep: Endpoint,
}

/// Connects and checks that the server is the engine the spec names (their type rules differ).
pub(crate) fn open(ep: &Endpoint, read_only: bool) -> Result<Conn> {
    let mut conn = connect(ep)?;
    let actual = server_engine(&mut conn, &ep.describe())?;
    if actual != ep.engine {
        return Err(Error::precondition(format!(
            "{} is a {actual} server, but the spec says engine = \"{}\"",
            ep.describe(),
            ep.engine
        ))
        .with_hint(format!(
            "set engine = \"{actual}\": MySQL, MariaDB and TiDB differ in JSON, UUID, range and transaction rules"
        )));
    }
    // TiDB rejects read-only sessions; there the source is read-only because it is sent only SELECT statements.
    if read_only && actual != Engine::Tidb {
        let s = "SET SESSION TRANSACTION READ ONLY";
        guard(s)?;
        conn.query_drop(s).map_err(|e| my_error(e, &ep.describe()))?;
    }
    Ok(conn)
}

impl MysqlSource {
    /// Connects with every transaction read-only (`SET SESSION TRANSACTION READ ONLY`; not on TiDB, see `open`).
    pub fn connect(ep: &Endpoint) -> Result<Self> {
        Ok(MysqlSource {
            conn: open(ep, true)?,
            ep: ep.clone(),
        })
    }

    fn ctx(&self) -> String {
        format!("source {}", self.ep.describe())
    }

    /// `SELECT <reads> FROM <table> AS s WHERE <bounds> ORDER BY <key>`, with its parameters.
    fn select(&self, t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>) -> (String, Vec<mysql::Value>) {
        let cols: Vec<String> = t
            .reads
            .iter()
            .map(|&i| format!("s.{}", ident(&t.source.columns[i].name)))
            .collect();
        let key: Vec<String> = t
            .source_key
            .iter()
            .map(|&i| format!("s.{}", ident(&t.source.columns[i].name)))
            .collect();
        let key_row = format!("({})", key.join(", "));
        let marks = format!("({})", vec!["?"; key.len()].join(", "));
        let mut params = Vec::new();
        let mut cond = Vec::new();
        if let Some(l) = low {
            cond.push(format!("{key_row} > {marks}"));
            params.extend(l.iter().map(to_param));
        }
        if let Some(h) = high {
            cond.push(format!("{key_row} <= {marks}"));
            params.extend(h.iter().map(to_param));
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

    fn decode(t: &TargetPlan, r: Row) -> Result<Vec<Value>> {
        let mut row = vec![Value::Null; t.source.columns.len()];
        for (v, &i) in r.unwrap().into_iter().zip(&t.reads) {
            let c = &t.source.columns[i];
            row[i] = from_mysql(v, &c.ty, &|| format!("{}.{}", t.source.name, c.name))?;
        }
        Ok(row)
    }
}

impl Source for MysqlSource {
    fn discover(&mut self) -> Result<Dataset> {
        let ctx = self.ctx();
        catalog::discover(&mut self.conn, &self.ep.schema, self.ep.engine, &ctx)
    }

    fn page(&mut self, t: &TargetPlan, after: Option<&[Value]>, limit: usize) -> Result<Vec<Vec<Value>>> {
        let (mut sql, params) = self.select(t, after, None);
        sql.push_str(&format!(" LIMIT {limit}"));
        let ctx = self.ctx();
        let rows: Vec<Row> = self.conn.exec(sql, params).map_err(|e| my_error(e, &ctx))?;
        rows.into_iter().map(|r| Self::decode(t, r)).collect()
    }

    /// Uniqueness under the key's collation, which is also the order paging uses: two values the collation calls
    /// equal ('a' and 'A' under a case-insensitive collation) would make keyset paging skip rows.
    fn key_is_unique(&mut self, t: &TargetPlan) -> Result<bool> {
        let key: Vec<String> = t.source_key.iter().map(|&i| ident(&t.source.columns[i].name)).collect();
        let sql = format!(
            "SELECT NOT EXISTS (SELECT 1 FROM {} GROUP BY {} HAVING COUNT(*) > 1)",
            qualified(&self.ep.schema, &t.source.name),
            key.join(", ")
        );
        let ctx = self.ctx();
        let v: Option<i64> = self.conn.exec_first(sql, ()).map_err(|e| my_error(e, &ctx))?;
        Ok(v == Some(1))
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        let ctx = self.ctx();
        for s in [
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            start_snapshot(self.ep.engine),
        ] {
            self.conn.query_drop(s).map_err(|e| my_error(e, &ctx))?;
        }
        Ok(())
    }

    fn end_snapshot(&mut self) -> Result<()> {
        let ctx = self.ctx();
        self.conn.query_drop("COMMIT").map_err(|e| my_error(e, &ctx))
    }

    fn scan(&mut self, t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>, sink: RowSink) -> Result<()> {
        let (sql, params) = self.select(t, low, high);
        let ctx = self.ctx();
        let result = self.conn.exec_iter(sql, params).map_err(|e| my_error(e, &ctx))?;
        for r in result {
            sink(Self::decode(t, r.map_err(|e| my_error(e, &ctx))?)?)?;
        }
        Ok(())
    }

    fn query_scalar(&mut self, sql: &str) -> Result<Value> {
        let ctx = self.ctx();
        scalar(&mut self.conn, sql, &ctx)
    }

    fn reconnect(&mut self) -> Result<()> {
        self.conn = open(&self.ep, true)?;
        Ok(())
    }
}
