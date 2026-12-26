//! The source side. A run lists each keyspace's keys once (SCAN, sorted) and pages through that list; a
//! verification lists them again when it starts. Redis has no snapshot: a key changed, added or removed after
//! the copy shows up as source drift in verification, which is then not established.

use crate::{READ_CHUNK, Session, connect, dataset, list_keys, prefix, read_rows};
use std::collections::HashMap;
use weftcheck_core::adapter::{RowSink, Source};
use weftcheck_core::model::{Dataset, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::Endpoint;
use weftcheck_core::{Error, Result};

pub struct RedisSource {
    s: Session,
    ep: Endpoint,
    /// Keys listed for the run's pages, per keyspace.
    run_keys: HashMap<String, Vec<Vec<u8>>>,
    /// Keys listed for the current verification (`begin_snapshot` … `end_snapshot`).
    snap_keys: Option<HashMap<String, Vec<Vec<u8>>>>,
}

fn key_bytes(k: &[Value]) -> Result<&[u8]> {
    match k {
        [Value::Bytes(b)] => Ok(b),
        _ => Err(Error::internal("a keyspace's key is one Bytes value")),
    }
}

impl RedisSource {
    pub fn connect(ep: &Endpoint) -> Result<Self> {
        Ok(RedisSource {
            s: connect(ep)?,
            ep: ep.clone(),
            run_keys: HashMap::new(),
            snap_keys: None,
        })
    }

    fn ctx(&self, table: &str) -> String {
        format!("source {}, keyspace {table}", self.ep.describe())
    }

    fn check_key(t: &TargetPlan) -> Result<()> {
        if t.source_key.len() != 1 || t.source.columns[t.source_key[0]].name != "key" {
            return Err(Error::precondition(format!(
                "target {:?}: a keyspace is read in key order: source_key must be key",
                t.name
            )));
        }
        Ok(())
    }
}

/// Reads `keys` in chunks, handing rows to `sink` until it says stop.
fn read(
    s: &mut Session,
    ctx: &str,
    plen: usize,
    keys: &[Vec<u8>],
    sink: &mut dyn FnMut(Vec<Value>) -> Result<bool>,
) -> Result<()> {
    for chunk in keys.chunks(READ_CHUNK) {
        for row in read_rows(s, plen, chunk, ctx)? {
            if !sink(row)? {
                return Ok(());
            }
        }
    }
    Ok(())
}

impl Source for RedisSource {
    fn discover(&mut self) -> Result<Dataset> {
        Ok(dataset(&self.ep))
    }

    fn page(&mut self, t: &TargetPlan, after: Option<&[Value]>, limit: usize) -> Result<Vec<Vec<Value>>> {
        Self::check_key(t)?;
        let table = t.source.name.clone();
        let pre = prefix(&self.ep, &table)?.to_string();
        if !self.run_keys.contains_key(&table) {
            let ctx = self.ctx(&table);
            let keys = list_keys(&mut self.s, &pre, false, &ctx)?;
            self.run_keys.insert(table.clone(), keys);
        }
        let keys = &self.run_keys[&table];
        let start = match after {
            Some(a) => {
                let a = key_bytes(a)?;
                keys.partition_point(|k| &k[pre.len()..] <= a)
            }
            None => 0,
        };
        // Keys removed since the listing are skipped, so a page reads on until it has `limit` rows.
        let ctx = self.ctx(&table);
        let mut rows = Vec::new();
        read(&mut self.s, &ctx, pre.len(), &keys[start..], &mut |r| {
            rows.push(r);
            Ok(rows.len() < limit)
        })?;
        Ok(rows)
    }

    fn key_is_unique(&mut self, _t: &TargetPlan) -> Result<bool> {
        Ok(true)
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        self.snap_keys = Some(HashMap::new());
        Ok(())
    }

    fn end_snapshot(&mut self) -> Result<()> {
        self.snap_keys = None;
        Ok(())
    }

    fn scan(&mut self, t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>, sink: RowSink) -> Result<()> {
        Self::check_key(t)?;
        let table = t.source.name.clone();
        let pre = prefix(&self.ep, &table)?.to_string();
        let listed = self.snap_keys.as_ref().is_some_and(|m| m.contains_key(&table));
        if !listed {
            let ctx = self.ctx(&table);
            let keys = list_keys(&mut self.s, &pre, false, &ctx)?;
            self.snap_keys
                .as_mut()
                .ok_or_else(|| Error::internal("scan outside a snapshot"))?
                .insert(table.clone(), keys);
        }
        let ctx = self.ctx(&table);
        let keys = &self.snap_keys.as_ref().expect("listed above")[&table];
        let bound = |b: Option<&[Value]>, none: usize| -> Result<usize> {
            Ok(match b {
                Some(b) => {
                    let b = key_bytes(b)?;
                    keys.partition_point(|k| &k[pre.len()..] <= b)
                }
                None => none,
            })
        };
        let (from, to) = (bound(low, 0)?, bound(high, keys.len())?);
        read(&mut self.s, &ctx, pre.len(), &keys[from..to.max(from)], &mut |r| {
            sink(r)?;
            Ok(true)
        })
    }

    fn query_scalar(&mut self, _sql: &str) -> Result<Value> {
        Err(Error::precondition(
            "Redis and Valkey cannot run [[invariant]] SQL queries",
        ))
    }

    fn reconnect(&mut self) -> Result<()> {
        self.s = connect(&self.ep)?;
        Ok(())
    }
}
