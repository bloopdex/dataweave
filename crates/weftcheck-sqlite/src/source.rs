//! SQLite as a source: a read-only (`query_only`) connection, keyset paging and snapshot scans.
//!
//! Source tables need not be STRICT, so a column's declared type is only an affinity: values are read strictly
//! against the canonical type the declaration maps to, and a value stored in another class (text in an INTEGER
//! column) is an error, never a silent reinterpretation. Declarations with NUMERIC affinity (DECIMAL, DATETIME,
//! BOOLEAN) are Opaque: their stored value is read as its text and converted in the mapping (`decimal(text(x))`).

use crate::{SqliteDestination, ident, open, sql_error, to_sql};
use rusqlite::params_from_iter;
use rusqlite::types::{Value as Sql, ValueRef};
use std::path::PathBuf;
use weftcheck_core::adapter::{Destination, RowSink, Source};
use weftcheck_core::model::value::float_text;
use weftcheck_core::model::{CanonicalType, Dataset, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::{Endpoint, Location};
use weftcheck_core::{Error, Result};

pub struct SqliteSource {
    /// Discovery, snapshots and invariant queries are the destination adapter's, on a read-only connection.
    inner: SqliteDestination,
}

impl SqliteSource {
    pub fn open(ep: &Endpoint) -> Result<Self> {
        let Location::SqliteFile(path) = &ep.location else {
            return Err(Error::internal("SQLite adapter given a non-SQLite endpoint"));
        };
        Ok(SqliteSource {
            inner: SqliteDestination {
                conn: open(path, true)?,
                path: path.clone(),
                lock: None,
            },
        })
    }

    fn path(&self) -> PathBuf {
        self.inner.path.clone()
    }

    fn select(t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>) -> (String, Vec<Sql>) {
        let cols: Vec<String> = t.reads.iter().map(|&i| ident(&t.source.columns[i].name)).collect();
        let key: Vec<String> = t.source_key.iter().map(|&i| ident(&t.source.columns[i].name)).collect();
        let key_row = format!("({})", key.join(", "));
        let mut params = Vec::new();
        let mut cond = Vec::new();
        for (bound, op) in [(low, ">"), (high, "<=")] {
            if let Some(vals) = bound {
                let marks: Vec<String> = vals
                    .iter()
                    .map(|v| {
                        params.push(to_sql(v));
                        format!("?{}", params.len())
                    })
                    .collect();
                cond.push(format!("{key_row} {op} ({})", marks.join(", ")));
            }
        }
        let mut sql = format!("SELECT {} FROM {}", cols.join(", "), ident(&t.source.name));
        if !cond.is_empty() {
            sql.push_str(&format!(" WHERE {}", cond.join(" AND ")));
        }
        sql.push_str(&format!(" ORDER BY {}", key.join(", ")));
        (sql, params)
    }

    fn query(&self, t: &TargetPlan, sql: &str, params: Vec<Sql>, sink: RowSink) -> Result<()> {
        let path = self.path();
        let mut st = self.inner.conn.prepare_cached(sql).map_err(|e| sql_error(e, &path))?;
        let mut rows = st.query(params_from_iter(params)).map_err(|e| sql_error(e, &path))?;
        while let Some(r) = rows.next().map_err(|e| sql_error(e, &path))? {
            let mut row = vec![Value::Null; t.source.columns.len()];
            for (n, &i) in t.reads.iter().enumerate() {
                let c = &t.source.columns[i];
                let v = r.get_ref(n).map_err(|e| sql_error(e, &path))?;
                row[i] = read_strict(v, &c.ty).map_err(|why| {
                    Error::database(format!("cannot read {}.{} as {}: {why}", t.source.name, c.name, c.ty))
                })?;
            }
            sink(row)?;
        }
        Ok(())
    }
}

/// A stored value as the column's canonical type; the error names the storage class, never the value.
pub(crate) fn read_strict(v: ValueRef, ty: &CanonicalType) -> std::result::Result<Value, String> {
    let class = |v: &ValueRef| match v {
        ValueRef::Null => "NULL",
        ValueRef::Integer(_) => "INTEGER",
        ValueRef::Real(_) => "REAL",
        ValueRef::Text(_) => "TEXT",
        ValueRef::Blob(_) => "BLOB",
    };
    let utf8 = |t: &[u8]| String::from_utf8(t.to_vec()).map_err(|_| "text is not valid UTF-8".to_string());
    Ok(match (v, ty) {
        (ValueRef::Null, _) => Value::Null,
        (ValueRef::Integer(i), CanonicalType::Int { .. }) => Value::Int(i),
        (ValueRef::Real(f), CanonicalType::Float { .. }) => Value::Float(f),
        (ValueRef::Text(t), CanonicalType::Text { .. }) => Value::Text(utf8(t)?),
        (ValueRef::Blob(b), CanonicalType::Bytes) => Value::Bytes(b.to_vec()),
        (ValueRef::Integer(i), CanonicalType::Opaque) => Value::Text(i.to_string()),
        (ValueRef::Real(f), CanonicalType::Opaque) => Value::Text(float_text(f)),
        (ValueRef::Text(t), CanonicalType::Opaque) => Value::Text(utf8(t)?),
        (ValueRef::Blob(b), CanonicalType::Opaque) => Value::Text(format!("\\x{}", weftcheck_core::adapter::hex(b))),
        (v, _) => return Err(format!("the value is stored as {}", class(&v))),
    })
}

impl Source for SqliteSource {
    fn discover(&mut self) -> Result<Dataset> {
        self.inner.discover()
    }

    fn page(&mut self, t: &TargetPlan, after: Option<&[Value]>, limit: usize) -> Result<Vec<Vec<Value>>> {
        let (mut sql, params) = Self::select(t, after, None);
        sql.push_str(&format!(" LIMIT {limit}"));
        let mut out = Vec::new();
        self.query(t, &sql, params, &mut |r| {
            out.push(r);
            Ok(())
        })?;
        Ok(out)
    }

    fn key_is_unique(&mut self, t: &TargetPlan) -> Result<bool> {
        let key: Vec<String> = t.source_key.iter().map(|&i| ident(&t.source.columns[i].name)).collect();
        let sql = format!(
            "SELECT NOT EXISTS (SELECT 1 FROM {} GROUP BY {} HAVING count(*) > 1)",
            ident(&t.source.name),
            key.join(", ")
        );
        let path = self.path();
        self.inner
            .conn
            .query_row(&sql, [], |r| r.get::<_, bool>(0))
            .map_err(|e| sql_error(e, &path))
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        self.inner.begin_snapshot()
    }

    fn end_snapshot(&mut self) -> Result<()> {
        self.inner.end_snapshot()
    }

    fn scan(&mut self, t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>, sink: RowSink) -> Result<()> {
        let (sql, params) = Self::select(t, low, high);
        self.query(t, &sql, params, sink)
    }

    fn query_scalar(&mut self, sql: &str) -> Result<Value> {
        self.inner.query_scalar(sql)
    }

    fn reconnect(&mut self) -> Result<()> {
        self.inner.conn = open(&self.inner.path, true)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CanonicalType as C;

    #[test]
    fn values_in_the_wrong_storage_class_are_errors() {
        assert_eq!(
            read_strict(ValueRef::Integer(5), &C::Int { bits: 64 }),
            Ok(Value::Int(5))
        );
        assert!(
            read_strict(ValueRef::Text(b"5"), &C::Int { bits: 64 })
                .unwrap_err()
                .contains("TEXT")
        );
        assert!(read_strict(ValueRef::Integer(5), &C::Bytes).is_err());
        assert_eq!(
            read_strict(ValueRef::Real(1.5), &C::Opaque),
            Ok(Value::Text("1.5".into()))
        );
        assert_eq!(
            read_strict(ValueRef::Blob(&[1, 171]), &C::Opaque),
            Ok(Value::Text("\\x01ab".into()))
        );
    }
}
