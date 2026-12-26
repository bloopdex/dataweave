//! Verification (docs/verification.md, ADR-006): the destination is compared with the specification applied to the
//! source, as multisets, with a keyed additive hash per bucket and a bounded drill-down into mismatched buckets.

use crate::adapter::{self, BatchRecord, Destination, Fingerprint, RunStatus, Source};
use crate::error::{Error, Result};
use crate::events::{Event, EventSink};
use crate::expr::eval::RefEval;
use crate::model::Value;
use crate::plan::{Outcome, Plan, PlanRefs, TargetPlan};
use crate::spec::Spec;
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::Instant;

pub const REPORT_FORMAT: &str = "weftcheck.verification/v1";
const BUCKETS: usize = 4096;
/// Most rows kept per side during drill-down; beyond it the report gives lower bounds.
const DRILL_CAP: usize = 10_000;
/// Most discrepancies listed per kind.
const LIST_CAP: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Passed,
    NotEstablished,
    Failed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Passed => "passed",
            Status::NotEstablished => "not_established",
            Status::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Verification {
    pub status: Status,
    /// The `weftcheck.verification/v1` document.
    pub report: Json,
}

/// Per-bucket count and 256-bit sum (little-endian limbs) of keyed row hashes.
struct Buckets {
    count: Vec<u64>,
    sum: Vec<[u64; 4]>,
}

impl Buckets {
    fn new() -> Self {
        Buckets {
            count: vec![0; BUCKETS],
            sum: vec![[0; 4]; BUCKETS],
        }
    }
    fn add(&mut self, b: usize, h: &[u8; 32]) {
        self.count[b] += 1;
        let mut carry = 0u128;
        for (i, limb) in self.sum[b].iter_mut().enumerate() {
            let x = u64::from_le_bytes(h[i * 8..i * 8 + 8].try_into().expect("8 bytes"));
            let s = *limb as u128 + x as u128 + carry;
            *limb = s as u64;
            carry = s >> 64;
        }
    }
}

struct Hasher {
    key: [u8; 32],
    buf: Vec<u8>,
}

impl Hasher {
    /// (bucket, row hash, encoded destination key) of a destination row.
    fn row(&mut self, t: &TargetPlan, values: &[Value]) -> (usize, [u8; 32], Vec<u8>) {
        let mut key = Vec::new();
        for &k in &t.dest_key {
            values[k].encode(&mut key);
        }
        self.buf.clear();
        self.buf.extend((t.name.len() as u64).to_be_bytes());
        self.buf.extend(t.name.as_bytes());
        self.buf.extend((key.len() as u64).to_be_bytes());
        self.buf.extend(&key);
        for v in values {
            v.encode(&mut self.buf);
        }
        let h = *blake3::keyed_hash(&self.key, &self.buf).as_bytes();
        let kb = blake3::keyed_hash(&self.key, &key);
        let b = (u64::from_le_bytes(kb.as_bytes()[..8].try_into().expect("8 bytes")) % BUCKETS as u64) as usize;
        (b, h, key)
    }
}

/// Verifies the latest completed run (or `run_id`) of this specification.
pub fn verify(
    spec: &Spec,
    plan: &Plan,
    run_id: Option<&str>,
    src: &mut dyn Source,
    dst: &mut dyn Destination,
    events: &mut dyn EventSink,
) -> Result<Verification> {
    let started = Instant::now();
    let runs = dst.runs()?;
    let run = match run_id {
        Some(id) => runs
            .iter()
            .find(|r| r.run_id == id)
            .ok_or_else(|| Error::precondition(format!("no run {id:?} in the ledger")))?,
        None => runs.iter().rev().find(|r| r.spec_hash == spec.hash).ok_or_else(|| {
            Error::precondition("no run of this specification in the ledger").with_hint("run `weftcheck run` first")
        })?,
    };
    if run.spec_hash != spec.hash {
        return Err(Error::precondition(format!(
            "run {} was made with a different specification",
            run.run_id
        )));
    }
    match adapter::status(&dst.events(&run.run_id)?) {
        RunStatus::Completed => {}
        RunStatus::Incomplete => {
            return Err(Error::precondition(format!("run {} is incomplete", run.run_id))
                .with_hint("resume it with `weftcheck run` before verifying"));
        }
        RunStatus::Abandoned => return Err(Error::precondition(format!("run {} was abandoned", run.run_id))),
    }
    let fp_key = adapter::parse_key_hex(&run.fingerprint_key)?;
    let mut ledger = BTreeMap::new();
    for t in &plan.targets {
        let rejected: HashSet<Vec<String>> = dst.rejected_keys(&run.run_id, &t.name)?.into_iter().collect();
        ledger.insert(t.name.clone(), (dst.batches(&run.run_id, &t.name)?, rejected));
    }
    let mut hasher = Hasher {
        key: adapter::random_key()?,
        buf: Vec::new(),
    };

    src.begin_snapshot()?;
    dst.begin_snapshot()?;
    let result = (|| {
        let mut targets = Vec::new();
        let mut statuses = Vec::new();
        for &i in &plan.order {
            let t = &plan.targets[i];
            let (batches, rejected) = &ledger[&t.name];
            let (s, j) = verify_target(plan, t, batches, rejected, &fp_key, &mut hasher, src, dst)?;
            events.emit(
                Event::new("target_verified")
                    .field("target", t.name.clone())
                    .field("status", s.as_str()),
            );
            statuses.push(s);
            targets.push(j);
        }
        let mut rels = Vec::new();
        for r in &plan.relationships {
            let (c, p) = (&plan.targets[r.child], &plan.targets[r.parent]);
            let n = dst.dangling(c, &r.child_columns, p, &r.parent_columns)?;
            let s = if n == 0 { Status::Passed } else { Status::Failed };
            statuses.push(s);
            rels.push(json!({
                "name": r.name, "child": c.name, "child_columns": r.child_columns, "parent": p.name,
                "parent_columns": r.parent_columns, "dangling": n, "status": s.as_str(),
            }));
        }
        let mut invs = Vec::new();
        for inv in &spec.invariants {
            let d = dst.query_scalar(&inv.destination)?;
            let (expected, how) = match &inv.source {
                Some(q) => (src.query_scalar(q)?.to_text(), "source"),
                None => (inv.expect.clone(), "expect"),
            };
            let actual = d.to_text();
            let equal = match (&inv.source, &expected) {
                (Some(_), _) => scalar_equal(&d, expected.as_deref()),
                (None, e) => *e == actual,
            };
            let s = if equal { Status::Passed } else { Status::Failed };
            statuses.push(s);
            invs.push(json!({ "name": inv.name, "compared_with": how, "expected": expected, "actual": actual, "status": s.as_str() }));
        }
        Ok((targets, rels, invs, statuses))
    })();
    let _ = src.end_snapshot();
    let _ = dst.end_snapshot();
    let (targets, rels, invs, statuses) = result?;

    let status = statuses.into_iter().max().unwrap_or(Status::Passed);
    let report = json!({
        "format": REPORT_FORMAT,
        "tool_version": crate::VERSION,
        "run_id": run.run_id,
        "spec_hash": spec.hash,
        "plan_hash": plan.hash,
        "run_plan_hash": run.plan_hash,
        "outcome": status.as_str(),
        "method": "content equal (keyed multiset hash, 256-bit, per key bucket)",
        "targets": targets,
        "relationships": rels,
        "invariants": invs,
        "verification_duration_ms": started.elapsed().as_millis() as u64,
    });
    dst.append_verification(&run.run_id, status.as_str(), &report.to_string())?;
    let event = if status == Status::Passed {
        "verified"
    } else {
        "verification_failed"
    };
    dst.append_event(&adapter::EventRecord::new(&run.run_id, event, None, status.as_str()))?;
    events.emit(Event::new("verification_finished").field("outcome", status.as_str()));
    Ok(Verification { status, report })
}

/// Invariant scalars compare canonically when both parse as numbers, else by text.
fn scalar_equal(actual: &Value, expected: Option<&str>) -> bool {
    let num = |s: &str| crate::model::Dec::parse(s).map(Value::Decimal);
    match (actual.to_text(), expected) {
        (None, None) => true,
        (Some(a), Some(e)) => match (num(&a), num(e)) {
            (Some(x), Some(y)) => x == y,
            _ => a == e,
        },
        _ => false,
    }
}

/// A key range `(low, high]` of the source and the batch that copied it (none for the range after the last batch).
type Range<'a> = (Option<Vec<String>>, Option<Vec<String>>, Option<&'a BatchRecord>);

/// An expected row from the source: destination values and the source key that produced them.
struct Expected {
    source_key: Vec<String>,
    values: Vec<Value>,
}

#[allow(clippy::too_many_arguments)]
fn verify_target(
    plan: &Plan,
    t: &TargetPlan,
    batches: &[BatchRecord],
    rejected: &HashSet<Vec<String>>,
    fp_key: &[u8; 32],
    hasher: &mut Hasher,
    src: &mut dyn Source,
    dst: &mut dyn Destination,
) -> Result<(Status, Json)> {
    let refs = PlanRefs { plan };
    let mut exp = Buckets::new();
    let mut act = Buckets::new();
    let (mut expected_rows, mut filtered, mut skipped_rejected, mut uncomputable) = (0u64, 0u64, 0u64, Vec::new());
    let mut drift = Vec::new();

    // Source pass, range by range as recorded at copy time, then whatever lies beyond the last range.
    let mut ranges: Vec<Range> = batches
        .iter()
        .map(|b| (b.low.clone(), Some(b.high.clone()), Some(b)))
        .collect();
    ranges.push((batches.last().map(|b| b.high.clone()), None, None));
    let mut added_after_copy = 0u64;
    for (low, high, batch) in &ranges {
        let low_v = low.as_ref().map(|k| adapter::key_values(t, k)).transpose()?;
        let high_v = high.as_ref().map(|k| adapter::key_values(t, k)).transpose()?;
        let mut fp = Fingerprint::new(fp_key);
        let mut n = 0u64;
        src.scan(t, low_v.as_deref(), high_v.as_deref(), &mut |row| {
            n += 1;
            fp.add(t, &row);
            let skey = adapter::key_text(&t.source_key.iter().map(|&i| row[i].clone()).collect::<Vec<_>>());
            match t.transform(&row, &refs as &dyn RefEval, plan.dest_engine) {
                Ok(Outcome::Filtered) => filtered += 1,
                _ if rejected.contains(&skey) => skipped_rejected += 1,
                Ok(Outcome::Row(v)) => {
                    expected_rows += 1;
                    let (b, h, _) = hasher.row(t, &v);
                    exp.add(b, &h);
                }
                Err(e) => uncomputable.push(json!({ "source_key": skey, "reason": e.message })),
            }
            Ok(())
        })?;
        match batch {
            Some(b) if fp.finish() != b.fingerprint => {
                drift.push(json!({ "seq": b.seq, "low": b.low, "high": b.high }))
            }
            Some(_) => {}
            None => added_after_copy = n,
        }
    }

    // Destination pass.
    let mut actual_rows = 0u64;
    dst.scan(t, &mut |v| {
        actual_rows += 1;
        let (b, h, _) = hasher.row(t, &v);
        act.add(b, &h);
        Ok(())
    })?;

    let mismatched: BTreeSet<usize> = (0..BUCKETS)
        .filter(|&b| exp.count[b] != act.count[b] || exp.sum[b] != act.sum[b])
        .collect();
    let mut discrepancies = json!({ "missing": [], "extra": [], "duplicate": [], "changed": [] });
    let mut truncated = false;
    if !mismatched.is_empty() {
        truncated = drill_down(plan, t, &mismatched, rejected, hasher, src, dst, &mut discrepancies)?;
    }
    let content = if mismatched.is_empty() && uncomputable.is_empty() {
        Status::Passed
    } else {
        Status::Failed
    };
    // shortcut: any drift makes the whole target unverifiable rather than attributing each discrepancy to a range;
    // upgrade when users need partial results on drifting sources.
    let status = if !drift.is_empty() || added_after_copy > 0 {
        Status::NotEstablished.max(content)
    } else {
        content
    };
    let reason = match status {
        Status::Passed => "destination equals the specification applied to the source".to_string(),
        _ if !drift.is_empty() || added_after_copy > 0 => {
            format!(
                "the source changed after the copy ({} ranges changed, {added_after_copy} rows added): copy it again to verify",
                drift.len()
            )
        }
        _ => format!("{} of {BUCKETS} key buckets differ", mismatched.len()),
    };
    Ok((
        status,
        json!({
            "name": t.name,
            "source": t.source.name,
            "status": status.as_str(),
            "reason": reason,
            "expected_rows": expected_rows,
            "actual_rows": actual_rows,
            "filtered_rows": filtered,
            "rejected_rows_skipped": skipped_rejected,
            "uncomputable_rows": uncomputable.into_iter().take(LIST_CAP).collect::<Vec<_>>(),
            "mismatched_buckets": mismatched.len(),
            "discrepancies": discrepancies,
            "discrepancies_truncated": truncated,
            "source_drift": drift,
            "source_rows_added_after_copy": added_after_copy,
        }),
    ))
}

/// Rescans both sides keeping only rows in mismatched buckets and classifies each destination key.
/// Returns whether the lists are incomplete.
#[allow(clippy::too_many_arguments)]
fn drill_down(
    plan: &Plan,
    t: &TargetPlan,
    buckets: &BTreeSet<usize>,
    rejected: &HashSet<Vec<String>>,
    hasher: &mut Hasher,
    src: &mut dyn Source,
    dst: &mut dyn Destination,
    out: &mut Json,
) -> Result<bool> {
    let refs = PlanRefs { plan };
    let mut truncated = false;
    let mut expected: BTreeMap<Vec<u8>, Expected> = BTreeMap::new();
    src.scan(t, None, None, &mut |row| {
        let skey = adapter::key_text(&t.source_key.iter().map(|&i| row[i].clone()).collect::<Vec<_>>());
        if let Ok(Outcome::Row(v)) = t.transform(&row, &refs as &dyn RefEval, plan.dest_engine)
            && !rejected.contains(&skey)
        {
            let (b, _, key) = hasher.row(t, &v);
            if buckets.contains(&b) {
                if expected.len() >= DRILL_CAP {
                    truncated = true;
                } else {
                    expected.insert(
                        key,
                        Expected {
                            source_key: skey,
                            values: v,
                        },
                    );
                }
            }
        }
        Ok(())
    })?;
    let mut actual: BTreeMap<Vec<u8>, Vec<Vec<Value>>> = BTreeMap::new();
    let mut kept = 0usize;
    dst.scan(t, &mut |v| {
        let (b, _, key) = hasher.row(t, &v);
        if buckets.contains(&b) {
            if kept >= DRILL_CAP {
                truncated = true;
            } else {
                kept += 1;
                actual.entry(key).or_default().push(v);
            }
        }
        Ok(())
    })?;

    let dest_key = |v: &[Value]| adapter::key_text(&t.dest_key.iter().map(|&k| v[k].clone()).collect::<Vec<_>>());
    let mut push = |kind: &str, item: Json| {
        let list = out[kind].as_array_mut().expect("array");
        if list.len() < LIST_CAP {
            list.push(item);
        } else {
            truncated = true;
        }
    };
    for (k, e) in &expected {
        match actual.get(k) {
            None => push(
                "missing",
                json!({ "key": dest_key(&e.values), "source_key": e.source_key }),
            ),
            Some(rows) => {
                if rows.len() > 1 {
                    push("duplicate", json!({ "key": dest_key(&e.values), "copies": rows.len() }));
                }
                let differing: Vec<&str> = t
                    .columns
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| rows[0][*i] != e.values[*i])
                    .map(|(_, c)| c.name.as_str())
                    .collect();
                if !differing.is_empty() {
                    push(
                        "changed",
                        json!({ "key": dest_key(&e.values), "source_key": e.source_key, "columns": differing }),
                    );
                }
            }
        }
    }
    for (k, rows) in &actual {
        if !expected.contains_key(k) {
            push("extra", json!({ "key": dest_key(&rows[0]), "copies": rows.len() }));
        }
    }
    Ok(truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_sums_are_order_independent_and_carry() {
        let mut a = Buckets::new();
        let mut b = Buckets::new();
        let h1 = [0xffu8; 32];
        let mut h2 = [0u8; 32];
        h2[0] = 1;
        a.add(3, &h1);
        a.add(3, &h2);
        b.add(3, &h2);
        b.add(3, &h1);
        assert_eq!(a.sum[3], b.sum[3]);
        // 0xff..ff + 1 wraps to 0 mod 2^256.
        assert_eq!(a.sum[3], [0; 4]);
        assert_eq!(a.count[3], 2);
        // A duplicate changes count and sum.
        b.add(3, &h2);
        assert_ne!((a.count[3], a.sum[3]), (b.count[3], b.sum[3]));
    }

    #[test]
    fn invariant_scalars_compare_numerically() {
        let d = |s: &str| Value::Decimal(crate::model::Dec::parse(s).unwrap());
        assert!(scalar_equal(&d("1234.50"), Some("1234.5")));
        assert!(scalar_equal(&Value::Int(7), Some("7.000")));
        assert!(!scalar_equal(&Value::Int(7), Some("7.01")));
        assert!(scalar_equal(&Value::Null, None));
        assert!(!scalar_equal(&Value::Null, Some("0")));
        assert!(scalar_equal(&Value::Text("x".into()), Some("x")));
    }
}
