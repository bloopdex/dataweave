//! The interfaces between the engine-independent core and the database adapters (docs/architecture.md), and the
//! ledger records the destination stores (ADR-005).

use crate::error::Result;
use crate::model::{Dataset, Value};
use crate::plan::TargetPlan;

/// Receives streamed rows. Returning an error stops the scan.
pub type RowSink<'a> = &'a mut dyn FnMut(Vec<Value>) -> Result<()>;

pub trait Source {
    /// The canonical schema of the source schema.
    fn discover(&mut self) -> Result<Dataset>;
    /// Up to `limit` rows with key > `after`, in key order, each indexed like `t.source.columns` (columns not in
    /// `t.reads` are NULL). Read in its own read-only transaction.
    fn page(&mut self, t: &TargetPlan, after: Option<&[Value]>, limit: usize) -> Result<Vec<Vec<Value>>>;
    /// Whether the target's source key is unique (checked before a run when the key is declared, not a primary key).
    fn key_is_unique(&mut self, t: &TargetPlan) -> Result<bool>;
    /// Starts one repeatable-read, read-only snapshot used by `scan` and `query_scalar` until `end_snapshot`.
    fn begin_snapshot(&mut self) -> Result<()>;
    fn end_snapshot(&mut self) -> Result<()>;
    /// Inside the snapshot: rows with `low < key <= high` (either bound optional), in key order.
    fn scan(&mut self, t: &TargetPlan, low: Option<&[Value]>, high: Option<&[Value]>, sink: RowSink) -> Result<()>;
    /// Inside the snapshot: a declared invariant query returning one value.
    fn query_scalar(&mut self, sql: &str) -> Result<Value>;
    /// Replaces a broken connection.
    fn reconnect(&mut self) -> Result<()>;
}

pub trait Destination {
    fn discover(&mut self) -> Result<Dataset>;
    /// Takes the migration lock for this destination; fails if another run holds it. Held until disconnect.
    fn lock(&mut self) -> Result<()>;
    /// Creates the ledger if it does not exist (the only DDL Weftcheck issues).
    fn ensure_ledger(&mut self) -> Result<()>;
    /// All runs, oldest first; empty if there is no ledger.
    fn runs(&mut self) -> Result<Vec<RunRecord>>;
    fn events(&mut self, run_id: &str) -> Result<Vec<EventRecord>>;
    /// Committed batches of a target, by sequence.
    fn batches(&mut self, run_id: &str, target: &str) -> Result<Vec<BatchRecord>>;
    fn rejected_keys(&mut self, run_id: &str, target: &str) -> Result<Vec<Vec<String>>>;
    fn create_run(&mut self, r: &RunRecord) -> Result<()>;
    fn append_event(&mut self, e: &EventRecord) -> Result<()>;
    fn append_verification(&mut self, run_id: &str, outcome: &str, report_json: &str) -> Result<()>;
    fn is_empty(&mut self, table: &str) -> Result<bool>;
    /// Inserts the rows (values in `t.columns` order), the rejects and the batch record in ONE transaction.
    fn write_batch(&mut self, t: &TargetPlan, rows: &[Vec<Value>], rejects: &[Reject], b: &BatchRecord) -> Result<()>;
    fn begin_snapshot(&mut self) -> Result<()>;
    fn end_snapshot(&mut self) -> Result<()>;
    /// Inside the snapshot: every row of the target's table, values in `t.columns` order, any order.
    fn scan(&mut self, t: &TargetPlan, sink: RowSink) -> Result<()>;
    /// Inside the snapshot: child rows whose non-NULL reference has no parent row.
    fn dangling(
        &mut self,
        child: &TargetPlan,
        child_columns: &[String],
        parent: &TargetPlan,
        parent_columns: &[String],
    ) -> Result<u64>;
    fn query_scalar(&mut self, sql: &str) -> Result<Value>;
    fn reconnect(&mut self) -> Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    pub run_id: String,
    /// Set by the destination on insert; empty when creating.
    pub created_at: String,
    pub spec_hash: String,
    pub plan_hash: String,
    pub spec_text: String,
    pub tool_version: String,
    /// Redacted endpoint descriptions.
    pub source: String,
    pub destination: String,
    /// Hex key of the per-batch source fingerprints, used again by verification to detect drift.
    pub fingerprint_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRecord {
    pub run_id: String,
    pub at: String,
    pub event: String,
    pub target: Option<String>,
    pub detail: String,
}

impl EventRecord {
    pub fn new(run_id: &str, event: &str, target: Option<&str>, detail: impl Into<String>) -> Self {
        EventRecord {
            run_id: run_id.into(),
            at: String::new(),
            event: event.into(),
            target: target.map(Into::into),
            detail: detail.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRecord {
    pub run_id: String,
    pub target: String,
    pub seq: i64,
    /// Canonical text of the key bounds: rows with `low < key <= high`. `low` is `None` for the first batch.
    pub low: Option<Vec<String>>,
    pub high: Vec<String>,
    pub read: i64,
    pub written: i64,
    pub filtered: i64,
    pub rejected: i64,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reject {
    /// Canonical text of the source key.
    pub key: Vec<String>,
    pub message: String,
}

/// A run's status, derived from its events (nothing in the ledger is updated).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Incomplete,
    Completed,
    Abandoned,
}

pub fn status(events: &[EventRecord]) -> RunStatus {
    if events.iter().any(|e| e.event == "abandoned") {
        RunStatus::Abandoned
    } else if events.iter().any(|e| e.event == "completed") {
        RunStatus::Completed
    } else {
        RunStatus::Incomplete
    }
}

/// Canonical text of key values (for the ledger).
pub fn key_text(key: &[Value]) -> Vec<String> {
    key.iter().map(|v| v.to_text().unwrap_or_default()).collect()
}

/// Key values from their canonical text, typed by the target's source key columns.
pub fn key_values(t: &TargetPlan, text: &[String]) -> Result<Vec<Value>> {
    if text.len() != t.source_key.len() {
        return Err(crate::Error::ledger(format!(
            "ledger key for {} has {} parts, expected {}",
            t.name,
            text.len(),
            t.source_key.len()
        )));
    }
    t.source_key
        .iter()
        .zip(text)
        .map(|(&i, s)| {
            crate::model::value::parse_text(s, &t.source.columns[i].ty).ok_or_else(|| {
                crate::Error::ledger(format!(
                    "ledger key for {} is not a valid {}",
                    t.name, t.source.columns[i].ty
                ))
            })
        })
        .collect()
}

/// Keyed hash of the source rows of one batch range, in key order: recomputed by verification to detect drift.
pub struct Fingerprint {
    hasher: blake3::Hasher,
    buf: Vec<u8>,
}

impl Fingerprint {
    pub fn new(key: &[u8; 32]) -> Self {
        Fingerprint {
            hasher: blake3::Hasher::new_keyed(key),
            buf: Vec::new(),
        }
    }
    pub fn add(&mut self, t: &TargetPlan, row: &[Value]) {
        self.buf.clear();
        for &i in &t.reads {
            row[i].encode(&mut self.buf);
        }
        self.hasher.update(&(self.buf.len() as u64).to_be_bytes());
        self.hasher.update(&self.buf);
    }
    pub fn finish(&self) -> String {
        self.hasher.finalize().to_hex().to_string()
    }
}

pub fn parse_key_hex(s: &str) -> Result<[u8; 32]> {
    let b = crate::model::value::parse_bytes_hex(&format!("\\x{s}")).filter(|b| b.len() == 32);
    b.map(|b| b.try_into().expect("32 bytes"))
        .ok_or_else(|| crate::Error::ledger("fingerprint key in the ledger is malformed"))
}

pub fn random_key() -> Result<[u8; 32]> {
    let mut k = [0u8; 32];
    getrandom::fill(&mut k).map_err(|e| crate::Error::internal(format!("no system randomness: {e}")))?;
    Ok(k)
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Allows only the statement kinds a destination adapter may issue (ADR-008): reads, inserts, the ledger's
/// `CREATE … IF NOT EXISTS`, session settings and transaction control. Every statement an adapter sends to the
/// destination passes it.
pub fn statement_guard(sql: &str) -> Result<()> {
    const ALLOWED: &[&str] = &[
        "SELECT ",
        "INSERT INTO ",
        "CREATE SCHEMA IF NOT EXISTS ",
        "CREATE TABLE IF NOT EXISTS ",
        "SET ",
        "START TRANSACTION",
        "BEGIN",
        "COMMIT",
        "ROLLBACK",
    ];
    let head = sql.trim_start();
    if ALLOWED
        .iter()
        .any(|p| head.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p)))
    {
        Ok(())
    } else {
        Err(crate::Error::internal(format!(
            "statement guard refused a destination statement starting {:?}",
            head.chars().take(30).collect::<String>()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::statement_guard;

    #[test]
    fn guard_allows_only_reads_inserts_and_ledger_ddl() {
        for ok in [
            "SELECT 1",
            "  insert into t SELECT",
            "CREATE TABLE IF NOT EXISTS x (a int)",
            "CREATE SCHEMA IF NOT EXISTS s",
            "SET x = 1",
            "BEGIN IMMEDIATE",
            "COMMIT",
        ] {
            assert!(statement_guard(ok).is_ok(), "{ok}");
        }
        for bad in [
            "DELETE FROM t",
            "UPDATE t SET a = 1",
            "TRUNCATE t",
            "DROP TABLE t",
            "CREATE TABLE t (a int)",
            "ALTER TABLE t ADD b int",
            "PRAGMA writable_schema = 1",
            "WITH x AS (DELETE FROM t RETURNING *) SELECT 1",
            "INSERTINTO",
            "ÉSELECT",
            "",
        ] {
            assert!(statement_guard(bad).is_err(), "{bad}");
        }
    }
}
