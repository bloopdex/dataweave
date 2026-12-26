//! The source side: SELECT-only sessions, keyset paging, snapshot-isolation scans.

use crate::catalog::{self, Casts};
use crate::{Session, connect, decode, ident, invariant_sql, qualified, write_text};
use tiberius::ColumnData;
use weftcheck_core::adapter::{RowSink, Source};
use weftcheck_core::model::{CanonicalType, Dataset, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::Endpoint;
use weftcheck_core::{Error, Result};

pub struct MssqlSource {
    s: Session,
    ep: Endpoint,
    casts: Casts,
}

/// `expr` (a parameter or an OPENJSON column holding canonical text) converted to the column's type.
pub(crate) fn cast_to(expr: &str, cast: &str) -> String {
    if cast.starts_with("binary") || cast.starts_with("varbinary") {
        format!("CONVERT({cast}, {expr}, 2)")
    } else if matches!(cast, "datetime" | "smalldatetime") {
        // These parse at most milliseconds from text; the value is checked to be exact for the type beforehand.
        format!("CAST(CAST({expr} AS datetime2(7)) AS {cast})")
    } else {
        format!("CAST({expr} AS {cast})")
    }
}

/// How a column is selected: exact types as they are, the rest converted to something tiberius reads exactly.
pub(crate) fn read_expr(alias: &str, c: &weftcheck_core::model::Column) -> String {
    let col = format!("{alias}.{}", ident(&c.name));
    match c.native.split(['(', ' ']).next().unwrap_or("") {
        // tiberius reads money as a float: read the exact decimal instead.
        "money" | "smallmoney" => format!("CAST({col} AS decimal(19,4))"),
        "geography" | "geometry" | "hierarchyid" => format!("{col}.ToString()"),
        "timestamp" => format!("CONVERT(varchar(max), {col}, 1)"),
        _ if c.ty == CanonicalType::Opaque => format!("CONVERT(nvarchar(max), {col})"),
        _ => col,
    }
}

impl MssqlSource {
    /// Connects. SQL Server has no read-only session: the source is sent only SELECT statements, and the source
    /// login should hold only SELECT (docs/connectors/sqlserver.md).
    pub fn connect(ep: &Endpoint) -> Result<Self> {
        Ok(MssqlSource {
            s: connect(ep)?,
            ep: ep.clone(),
            casts: Casts::new(),
        })
    }

    fn ctx(&self) -> String {
        format!("source {}", self.ep.describe())
    }

    fn cast(&self, t: &TargetPlan, i: usize) -> String {
        let c = &t.source.columns[i];
        self.casts
            .get(&(t.source.name.clone(), c.name.clone()))
            .cloned()
            .unwrap_or_else(|| c.native.clone())
    }

    /// `(k1, k2, …) <op> (v1, v2, …)` expanded for T-SQL, which has no row comparison; `inclusive` makes it `<=`/`>=`.
    fn compare(
        &self,
        t: &TargetPlan,
        vals: &[Value],
        greater: bool,
        inclusive: bool,
        params: &mut Vec<Option<String>>,
    ) -> String {
        let op = if greater { ">" } else { "<" };
        let mut terms = Vec::new();
        for (n, (&i, v)) in t.source_key.iter().zip(vals).enumerate() {
            params.push(write_text(v));
            let p = cast_to(&format!("@P{}", params.len()), &self.cast(t, i));
            let col = format!("s.{}", ident(&t.source.columns[i].name));
            let last = n + 1 == t.source_key.len();
            terms.push((col, p, last));
        }
        // Built from the last column outwards: c1 op v1 OR (c1 = v1 AND (c2 op v2 OR (…)))
        let mut expr = String::new();
        for (col, p, last) in terms.into_iter().rev() {
            let this = if last && inclusive {
                format!("{col} {op}= {p}")
            } else {
                format!("{col} {op} {p}")
            };
            expr = if expr.is_empty() {
                this
            } else {
                format!("({this} OR ({col} = {p} AND {expr}))")
            };
        }
        format!("({expr})")
    }

    fn select(
        &self,
        t: &TargetPlan,
        top: Option<usize>,
        low: Option<&[Value]>,
        high: Option<&[Value]>,
    ) -> (String, Vec<Option<String>>) {
        let cols: Vec<String> = t.reads.iter().map(|&i| read_expr("s", &t.source.columns[i])).collect();
        let key: Vec<String> = t
            .source_key
            .iter()
            .map(|&i| format!("s.{}", ident(&t.source.columns[i].name)))
            .collect();
        let mut params = Vec::new();
        let mut cond = Vec::new();
        if let Some(l) = low {
            cond.push(self.compare(t, l, true, false, &mut params));
        }
        if let Some(h) = high {
            cond.push(self.compare(t, h, false, true, &mut params));
        }
        let mut sql = format!(
            "SELECT {}{} FROM {} AS s",
            top.map(|n| format!("TOP ({n}) ")).unwrap_or_default(),
            cols.join(", "),
            qualified(&self.ep.schema, &t.source.name)
        );
        if !cond.is_empty() {
            sql.push_str(&format!(" WHERE {}", cond.join(" AND ")));
        }
        sql.push_str(&format!(" ORDER BY {}", key.join(", ")));
        (sql, params)
    }

    fn row(t: &TargetPlan, cells: Vec<ColumnData<'static>>) -> Result<Vec<Value>> {
        let mut row = vec![Value::Null; t.source.columns.len()];
        for (cell, &i) in cells.into_iter().zip(&t.reads) {
            let c = &t.source.columns[i];
            row[i] = decode(cell, &c.ty, &|| format!("{}.{}", t.source.name, c.name))?;
        }
        Ok(row)
    }
}

impl Source for MssqlSource {
    fn discover(&mut self) -> Result<Dataset> {
        let ctx = self.ctx();
        let (d, casts) = catalog::discover(&mut self.s, &self.ep.schema, &ctx)?;
        self.casts = casts;
        Ok(d)
    }

    fn page(&mut self, t: &TargetPlan, after: Option<&[Value]>, limit: usize) -> Result<Vec<Vec<Value>>> {
        let (sql, params) = self.select(t, Some(limit), after, None);
        let ctx = self.ctx();
        self.s
            .rows(&sql, &params, &ctx)?
            .into_iter()
            .map(|r| Self::row(t, r))
            .collect()
    }

    fn key_is_unique(&mut self, t: &TargetPlan) -> Result<bool> {
        let key: Vec<String> = t.source_key.iter().map(|&i| ident(&t.source.columns[i].name)).collect();
        let sql = format!(
            "SELECT CAST(CASE WHEN EXISTS (SELECT 1 FROM {} GROUP BY {} HAVING COUNT_BIG(*) > 1) THEN 0 ELSE 1 END AS bit)",
            qualified(&self.ep.schema, &t.source.name),
            key.join(", ")
        );
        let ctx = self.ctx();
        let rows = self.s.rows(&sql, &[], &ctx)?;
        Ok(matches!(
            rows.first().and_then(|r| r.first()),
            Some(ColumnData::Bit(Some(true)))
        ))
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        let ctx = self.ctx();
        self.s
            .simple("SET TRANSACTION ISOLATION LEVEL SNAPSHOT; BEGIN TRANSACTION", &ctx)
    }

    fn end_snapshot(&mut self) -> Result<()> {
        let ctx = self.ctx();
        self.s
            .simple("COMMIT; SET TRANSACTION ISOLATION LEVEL READ COMMITTED", &ctx)
    }

    fn scan(&mut self, t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>, sink: RowSink) -> Result<()> {
        let (sql, params) = self.select(t, None, low, high);
        let ctx = self.ctx();
        self.s
            .each(&sql, &params, &ctx, &mut |cells| sink(Self::row(t, cells)?))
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

/// Runs an invariant query (exactly one row, one column) and reads its value by its TDS type.
pub(crate) fn scalar(s: &mut Session, sql: &str, ctx: &str) -> Result<Value> {
    let q = invariant_sql(sql)?;
    let rows = s.rows(&q, &[], ctx)?;
    if rows.len() != 1 || rows[0].len() != 1 {
        return Err(Error::precondition(format!(
            "an invariant query must return one row of one column, it returned {} row(s)",
            rows.len()
        )));
    }
    let cell = rows
        .into_iter()
        .next()
        .and_then(|r| r.into_iter().next())
        .expect("one cell");
    let ty = match cell {
        ColumnData::Bit(_) => CanonicalType::Bool,
        _ => CanonicalType::Opaque,
    };
    decode(cell, &ty, &|| "the invariant result".into())
}
