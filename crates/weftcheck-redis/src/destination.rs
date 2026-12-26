//! The destination side: one Lua script per batch writes its keys and its ledger records, the ledger (lists of
//! JSON records under `weftcheck:`), and the run lock (a lease key renewed by a thread).
//!
//! A script runs atomically, but Redis does not roll back the commands a failing script already ran. So the script
//! checks everything that can be checked first (the lease, that no key exists), and if a write still fails (out
//! of memory, say) it deletes the keys it created in this batch before returning the error: those keys did not
//! exist when it started, so nothing else is touched.

use crate::{READ_CHUNK, Session, connect, dataset, list_keys, prefix, read_rows, redis_error, value_args};
use serde_json::{Value as J, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;
use weftcheck_core::adapter::{BatchRecord, Destination, EventRecord, Reject, RowSink, RunRecord};
use weftcheck_core::model::{Bounded, Dataset, Value};
use weftcheck_core::plan::TargetPlan;
use weftcheck_core::spec::{Endpoint, LEDGER_KEY_PREFIX};
use weftcheck_core::{Error, ErrorKind, Result};

pub const LEDGER_FORMAT: i64 = 1;
const LEASE_MS: u64 = 60_000;
const RENEW: Duration = Duration::from_secs(15);

fn ledger_key(parts: &[&str]) -> String {
    format!("{LEDGER_KEY_PREFIX}{}", parts.join(":"))
}

/// Writes one batch. KEYS: the lock, the batch list, the reject list, then the rows' keys. ARGV: the lock holder,
/// the batch record, the number of rejects, the rejects, then per row its type, its expiry time (milliseconds, or
/// empty), its argument count and its arguments (`value_args`).
const BATCH_SCRIPT: &str = r#"
if redis.call('GET', KEYS[1]) ~= ARGV[1] then
  return redis.error_reply('WEFTCHECK lock lost')
end
for i = 4, #KEYS do
  if redis.call('EXISTS', KEYS[i]) == 1 then
    return redis.error_reply('WEFTCHECK exists')
  end
end
local a = 4 + tonumber(ARGV[3])
local function chunks(cmd, key, from, to)
  local i = from
  while i <= to do
    local j = math.min(i + 999, to)
    redis.call(cmd, key, unpack(ARGV, i, j))
    i = j + 1
  end
end
local function write(key)
  local t, exp, n = ARGV[a], ARGV[a + 1], tonumber(ARGV[a + 2])
  local first, last = a + 3, a + 2 + n
  a = last + 1
  if t == 'string' then
    redis.call('SET', key, ARGV[first])
  elseif t == 'hash' then
    chunks('HSET', key, first, last)
  elseif t == 'list' then
    chunks('RPUSH', key, first, last)
  elseif t == 'set' then
    chunks('SADD', key, first, last)
  elseif t == 'zset' then
    chunks('ZADD', key, first, last)
  elseif t == 'stream' then
    local entries, i = tonumber(ARGV[first]), first + 1
    if entries == 0 then
      redis.call('XADD', key, '0-1', 'weftcheck', '')
      redis.call('XDEL', key, '0-1')
    end
    for _ = 1, entries do
      local nf = tonumber(ARGV[i + 1])
      redis.call('XADD', key, ARGV[i], unpack(ARGV, i + 2, i + 1 + 2 * nf))
      i = i + 2 + 2 * nf
    end
    redis.call('XSETID', key, ARGV[i], 'ENTRIESADDED', ARGV[i + 1], 'MAXDELETEDID', ARGV[i + 2])
  else
    error('unknown type ' .. t)
  end
  if exp ~= '' then
    redis.call('PEXPIREAT', key, exp)
  end
end
for i = 4, #KEYS do
  local ok, err = pcall(write, KEYS[i])
  if not ok then
    for j = 4, i do
      redis.call('DEL', KEYS[j])
    end
    if type(err) == 'table' then
      err = err.err
    end
    return redis.error_reply('WEFTCHECK write failed: ' .. tostring(err))
  end
end
redis.call('RPUSH', KEYS[2], ARGV[2])
for i = 4, 3 + tonumber(ARGV[3]) do
  redis.call('RPUSH', KEYS[3], ARGV[i])
end
return 'OK'
"#;

const RENEW_SCRIPT: &str = "if redis.call('GET', KEYS[1]) == ARGV[1] then \
     return redis.call('PEXPIRE', KEYS[1], ARGV[2]) else return 0 end";
const RELEASE_SCRIPT: &str = "if redis.call('GET', KEYS[1]) == ARGV[1] then \
     return redis.call('DEL', KEYS[1]) else return 0 end";

/// The run lock: `weftcheck:lock` holds this process's random holder ID with a lease, renewed by a thread on its
/// own connection while the process runs.
struct Lease {
    holder: String,
    lost: Arc<AtomicBool>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub struct RedisDestination {
    s: Session,
    ep: Endpoint,
    lease: Option<Lease>,
}

fn record(s: &[u8]) -> Result<J> {
    serde_json::from_slice(s).map_err(|_| Error::ledger("a ledger record is not the JSON this Weftcheck writes"))
}

fn text(j: &J, k: &str) -> String {
    j.get(k).and_then(J::as_str).unwrap_or_default().to_string()
}

fn int(j: &J, k: &str) -> i64 {
    j.get(k).and_then(J::as_i64).unwrap_or(0)
}

fn key_list(j: &J, k: &str) -> Result<Option<Vec<String>>> {
    match j.get(k) {
        None | Some(J::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|_| Error::ledger("a key in the ledger is not a JSON array of strings")),
    }
}

impl RedisDestination {
    pub fn connect(ep: &Endpoint) -> Result<Self> {
        Ok(RedisDestination {
            s: connect(ep)?,
            ep: ep.clone(),
            lease: None,
        })
    }

    fn ctx(&self) -> String {
        format!("destination {}", self.ep.describe())
    }

    fn list(&mut self, key: &str) -> Result<Vec<Vec<u8>>> {
        let ctx = self.ctx();
        redis::cmd("LRANGE")
            .arg(key)
            .arg(0)
            .arg(-1)
            .query(&mut self.s.conn)
            .map_err(|e| redis_error(e, &ctx))
    }

    fn push(&mut self, key: &str, rec: &J) -> Result<()> {
        let ctx = self.ctx();
        redis::cmd("RPUSH")
            .arg(key)
            .arg(rec.to_string())
            .query::<i64>(&mut self.s.conn)
            .map_err(|e| redis_error(e, &ctx))?;
        Ok(())
    }

    /// The server's clock as the ledger's text form, so every process writing the ledger uses one clock.
    fn now(&mut self) -> Result<String> {
        let ctx = self.ctx();
        let (secs, micros): (i64, i64) = redis::cmd("TIME")
            .query(&mut self.s.conn)
            .map_err(|e| redis_error(e, &ctx))?;
        Ok(
            Value::TimestampTz(Bounded::Finite(i128::from(secs) * 1_000_000 + i128::from(micros)))
                .to_text()
                .unwrap_or_default(),
        )
    }

    fn holder(&self) -> Result<&str> {
        let l = self
            .lease
            .as_ref()
            .ok_or_else(|| Error::internal("a batch written without the run lock"))?;
        if l.lost.load(Ordering::SeqCst) {
            return Err(Error::precondition(
                "this process lost the destination's run lock (its lease expired); nothing of this batch was written",
            ));
        }
        Ok(&l.holder)
    }
}

impl Destination for RedisDestination {
    fn discover(&mut self) -> Result<Dataset> {
        Ok(dataset(&self.ep))
    }

    fn lock(&mut self) -> Result<()> {
        if self.lease.is_some() {
            return Ok(());
        }
        let ctx = self.ctx();
        let lock = ledger_key(&["lock"]);
        let holder = weftcheck_core::adapter::hex(&weftcheck_core::adapter::random_key()?[..16]);
        let taken: Option<String> = redis::cmd("SET")
            .arg(&lock)
            .arg(&holder)
            .arg("NX")
            .arg("PX")
            .arg(LEASE_MS)
            .query(&mut self.s.conn)
            .map_err(|e| redis_error(e, &ctx))?;
        if taken.is_none() {
            return Err(
                Error::precondition("another Weftcheck process is running against this destination").with_hint(
                    "the lock is the key weftcheck:lock, a lease renewed while its process runs: it expires a minute \
                     after that process ends",
                ),
            );
        }
        // The renewer has its own connection: the main one may be busy with a long batch.
        let mut renewer = connect(&self.ep)?;
        let lost = Arc::new(AtomicBool::new(false));
        let (stop, rx) = mpsc::channel::<()>();
        let thread = {
            let (holder, lost) = (holder.clone(), lost.clone());
            std::thread::spawn(move || {
                loop {
                    match rx.recv_timeout(RENEW) {
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            let renewed: redis::RedisResult<i64> = redis::cmd("EVAL")
                                .arg(RENEW_SCRIPT)
                                .arg(1)
                                .arg(&lock)
                                .arg(&holder)
                                .arg(LEASE_MS)
                                .query(&mut renewer.conn);
                            // A failed renewal is retried; a lock that is no longer ours is lost for good.
                            if renewed.is_ok_and(|n| n == 0) {
                                lost.store(true, Ordering::SeqCst);
                                return;
                            }
                        }
                        _ => {
                            let _: redis::RedisResult<i64> = redis::cmd("EVAL")
                                .arg(RELEASE_SCRIPT)
                                .arg(1)
                                .arg(&lock)
                                .arg(&holder)
                                .query(&mut renewer.conn);
                            return;
                        }
                    }
                }
            })
        };
        self.lease = Some(Lease {
            holder,
            lost,
            stop: Some(stop),
            thread: Some(thread),
        });
        Ok(())
    }

    fn ensure_ledger(&mut self) -> Result<()> {
        let ctx = self.ctx();
        let meta = ledger_key(&["meta"]);
        let _: i64 = redis::cmd("HSETNX")
            .arg(&meta)
            .arg("format")
            .arg(LEDGER_FORMAT)
            .query(&mut self.s.conn)
            .map_err(|e| redis_error(e, &ctx))?;
        let format: Option<i64> = redis::cmd("HGET")
            .arg(&meta)
            .arg("format")
            .query(&mut self.s.conn)
            .map_err(|e| redis_error(e, &ctx))?;
        if format != Some(LEDGER_FORMAT) {
            return Err(Error::ledger(format!(
                "ledger {meta} has format {format:?}; this Weftcheck reads format {LEDGER_FORMAT}"
            )));
        }
        Ok(())
    }

    fn runs(&mut self) -> Result<Vec<RunRecord>> {
        self.list(&ledger_key(&["runs"]))?
            .iter()
            .map(|r| {
                let j = record(r)?;
                Ok(RunRecord {
                    run_id: text(&j, "run_id"),
                    created_at: text(&j, "created_at"),
                    spec_hash: text(&j, "spec_hash"),
                    plan_hash: text(&j, "plan_hash"),
                    spec_text: text(&j, "spec_text"),
                    tool_version: text(&j, "tool_version"),
                    source: text(&j, "source"),
                    destination: text(&j, "destination"),
                    fingerprint_key: text(&j, "fingerprint_key"),
                })
            })
            .collect()
    }

    fn events(&mut self, run_id: &str) -> Result<Vec<EventRecord>> {
        self.list(&ledger_key(&["events", run_id]))?
            .iter()
            .map(|r| {
                let j = record(r)?;
                Ok(EventRecord {
                    run_id: run_id.into(),
                    at: text(&j, "at"),
                    event: text(&j, "event"),
                    target: j.get("target").and_then(J::as_str).map(String::from),
                    detail: text(&j, "detail"),
                })
            })
            .collect()
    }

    fn batches(&mut self, run_id: &str, target: &str) -> Result<Vec<BatchRecord>> {
        self.list(&ledger_key(&["batches", run_id, target]))?
            .iter()
            .map(|r| {
                let j = record(r)?;
                Ok(BatchRecord {
                    run_id: run_id.into(),
                    target: target.into(),
                    seq: int(&j, "seq"),
                    low: key_list(&j, "low")?,
                    high: key_list(&j, "high")?.unwrap_or_default(),
                    read: int(&j, "read"),
                    written: int(&j, "written"),
                    filtered: int(&j, "filtered"),
                    rejected: int(&j, "rejected"),
                    fingerprint: text(&j, "fingerprint"),
                })
            })
            .collect()
    }

    fn rejected_keys(&mut self, run_id: &str, target: &str) -> Result<Vec<Vec<String>>> {
        self.list(&ledger_key(&["rejects", run_id, target]))?
            .iter()
            .map(|r| {
                let j = record(r)?;
                Ok(key_list(&j, "key")?.unwrap_or_default())
            })
            .collect()
    }

    fn create_run(&mut self, r: &RunRecord) -> Result<()> {
        let rec = json!({
            "run_id": r.run_id, "created_at": self.now()?, "spec_hash": r.spec_hash, "plan_hash": r.plan_hash,
            "spec_text": r.spec_text, "tool_version": r.tool_version, "source": r.source,
            "destination": r.destination, "fingerprint_key": r.fingerprint_key,
        });
        self.push(&ledger_key(&["runs"]), &rec)
    }

    fn append_event(&mut self, e: &EventRecord) -> Result<()> {
        let rec = json!({ "at": self.now()?, "event": e.event, "target": e.target, "detail": e.detail });
        self.push(&ledger_key(&["events", &e.run_id]), &rec)
    }

    fn append_verification(&mut self, run_id: &str, outcome: &str, report_json: &str) -> Result<()> {
        let rec = json!({ "at": self.now()?, "outcome": outcome, "report": report_json });
        self.push(&ledger_key(&["verifications", run_id]), &rec)
    }

    fn is_empty(&mut self, table: &str) -> Result<bool> {
        let pre = prefix(&self.ep, table)?.to_string();
        let ctx = format!("{}, keyspace {table}", self.ctx());
        Ok(list_keys(&mut self.s, &pre, true, &ctx)?.is_empty())
    }

    fn write_batch(&mut self, t: &TargetPlan, rows: &[Vec<Value>], rejects: &[Reject], b: &BatchRecord) -> Result<()> {
        let pre = prefix(&self.ep, &t.name)?.as_bytes().to_vec();
        let ctx = format!("{}, keyspace {}", self.ctx(), t.name);
        let row_error = |m: String| Error::new(ErrorKind::RowError, format!("{ctx}: {m}"));
        let col = |name: &str| {
            t.columns
                .iter()
                .position(|c| c.name == name)
                .ok_or_else(|| Error::internal(format!("column {name} is not planned")))
        };
        let (k, ty, v, exp) = (col("key")?, col("type")?, col("value")?, col("expires_at")?);
        let mut c = redis::cmd("EVAL");
        c.arg(BATCH_SCRIPT)
            .arg(3 + rows.len())
            .arg(ledger_key(&["lock"]))
            .arg(ledger_key(&["batches", &b.run_id, &b.target]))
            .arg(ledger_key(&["rejects", &b.run_id, &b.target]));
        for r in rows {
            let Value::Bytes(key) = &r[k] else {
                return Err(row_error(format!("key is {}, not Bytes", r[k].type_name())));
            };
            c.arg([pre.as_slice(), key].concat());
        }
        let batch = json!({
            "seq": b.seq, "low": b.low, "high": b.high, "read": b.read, "written": b.written,
            "filtered": b.filtered, "rejected": b.rejected, "fingerprint": b.fingerprint,
        });
        c.arg(self.holder()?).arg(batch.to_string()).arg(rejects.len());
        for rj in rejects {
            c.arg(json!({ "seq": b.seq, "key": rj.key, "message": rj.message }).to_string());
        }
        for r in rows {
            let (Value::Text(ty), Value::Json(val)) = (&r[ty], &r[v]) else {
                return Err(row_error("type must be text and value Json".into()));
            };
            let args = value_args(ty, val).map_err(row_error)?;
            let expiry = match &r[exp] {
                Value::Null => String::new(),
                Value::TimestampTz(Bounded::Finite(us)) => (us / 1000).to_string(),
                other => return Err(row_error(format!("expires_at is {}", other.type_name()))),
            };
            c.arg(ty.as_str()).arg(expiry).arg(args.len()).arg(args);
        }
        match c.query::<String>(&mut self.s.conn) {
            Ok(_) => Ok(()),
            Err(e) if e.code() == Some("WEFTCHECK") && e.detail() == Some("exists") => Err(Error::precondition(
                format!(
                    "{ctx}: a key of this batch already exists in the destination; nothing of the batch was written"
                ),
            )
            .with_hint(
                "Weftcheck never overwrites: remove the key, or map the source to an empty keyspace, then run again to \
                 resume",
            )),
            Err(e) if e.code() == Some("WEFTCHECK") && e.detail() == Some("lock lost") => Err(Error::precondition(
                "this process lost the destination's run lock (its lease expired); nothing of this batch was written",
            )),
            Err(e) => Err(redis_error(e, &ctx)),
        }
    }

    fn begin_snapshot(&mut self) -> Result<()> {
        Ok(())
    }

    fn end_snapshot(&mut self) -> Result<()> {
        Ok(())
    }

    fn scan(&mut self, t: &TargetPlan, sink: RowSink) -> Result<()> {
        let pre = prefix(&self.ep, &t.name)?.to_string();
        let ctx = format!("{}, keyspace {}", self.ctx(), t.name);
        let table = crate::table(&t.name);
        let pick: Vec<usize> = t
            .columns
            .iter()
            .map(|cp| table.columns.iter().position(|c| c.name == cp.name))
            .collect::<Option<_>>()
            .ok_or_else(|| Error::internal("a planned column is not a keyspace column"))?;
        let keys = list_keys(&mut self.s, &pre, false, &ctx)?;
        for chunk in keys.chunks(READ_CHUNK) {
            for row in read_rows(&mut self.s, pre.len(), chunk, &ctx)? {
                sink(pick.iter().map(|&i| row[i].clone()).collect())?;
            }
        }
        Ok(())
    }

    fn dangling(&mut self, _: &TargetPlan, _: &[String], _: &TargetPlan, _: &[String]) -> Result<u64> {
        Err(Error::precondition(
            "Redis and Valkey have no references between keys to verify",
        ))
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
