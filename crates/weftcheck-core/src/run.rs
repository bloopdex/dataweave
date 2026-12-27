//! The executor (docs/architecture.md § Executor, ADR-005): copies each target in batches; each batch's rows and its
//! ledger record commit in one destination transaction, so a crash at any point resumes without duplicates or gaps.

use crate::adapter::{self, BatchRecord, Destination, EventRecord, Fingerprint, Reject, RunRecord, RunStatus, Source};
use crate::error::{Error, ErrorKind, Result};
use crate::events::{Event, EventSink};
use crate::expr::eval::RefEval;
use crate::plan::{Outcome, Plan, PlanRefs, TargetPlan};
use crate::spec::{RowErrorPolicy, Spec};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetReport {
    pub name: String,
    pub read: i64,
    pub written: i64,
    pub filtered: i64,
    pub rejected: i64,
    pub batches: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    pub run_id: String,
    pub resumed: bool,
    /// Totals over the whole run, including batches committed before a resume.
    pub targets: Vec<TargetReport>,
    pub duration_ms: u128,
}

/// Crash simulation for fault-injection tests: aborts the process when `WEFTCHECK_FAILPOINT` names this point.
#[cfg(feature = "failpoints")]
pub fn failpoint(name: &str) {
    if std::env::var("WEFTCHECK_FAILPOINT").is_ok_and(|v| v == name) {
        eprintln!("weftcheck: failpoint {name} reached, aborting");
        std::process::abort();
    }
}
#[cfg(not(feature = "failpoints"))]
#[inline(always)]
pub fn failpoint(_: &str) {}

const MAX_ATTEMPTS: u32 = 5;

/// Runs (or resumes) the migration described by `plan`.
pub fn run(
    spec: &Spec,
    plan: &Plan,
    src: &mut dyn Source,
    dst: &mut dyn Destination,
    events: &mut dyn EventSink,
) -> Result<RunReport> {
    let started = Instant::now();
    dst.lock()?;
    dst.ensure_ledger()?;
    let (run, resumed) = open_run(spec, plan, src, dst)?;
    let key = adapter::parse_key_hex(&run.fingerprint_key)?;
    events.emit(
        Event::new(if resumed { "run_resumed" } else { "run_started" })
            .field("run_id", run.run_id.clone())
            .field("plan", plan.hash.clone()),
    );

    let mut reports = Vec::new();
    for &i in &plan.order {
        let t = &plan.targets[i];
        let mut attempt = 0;
        let report = loop {
            match copy_target(spec, plan, t, &run.run_id, &key, src, dst, events) {
                Err(e) if e.kind.is_transient() && attempt + 1 < MAX_ATTEMPTS => {
                    attempt += 1;
                    let wait = Duration::from_millis(200 * 2u64.pow(attempt));
                    events.emit(
                        Event::new("retry")
                            .field("target", t.name.clone())
                            .field("attempt", attempt)
                            .field("reason", e.message.clone()),
                    );
                    std::thread::sleep(wait);
                    // Crash-only recovery: reconnect and re-read the resume point from the ledger.
                    let _ = src.reconnect();
                    // A new session does not hold the old one's lock. If it cannot take it again, another process
                    // may be writing: stop rather than copy unlocked. (A failed reconnect fails the next attempt.)
                    if dst.reconnect().is_ok() {
                        dst.lock()?;
                    }
                }
                other => break other?,
            }
        };
        reports.push(report);
    }
    dst.append_event(&EventRecord::new(&run.run_id, "completed", None, ""))?;
    let duration_ms = started.elapsed().as_millis();
    events.emit(
        Event::new("run_completed")
            .field("run_id", run.run_id.clone())
            .field("copy_duration_ms", duration_ms as u64),
    );
    Ok(RunReport {
        run_id: run.run_id,
        resumed,
        targets: reports,
        duration_ms,
    })
}

/// Resumes the incomplete run of this spec and plan, or starts a new one after the preconditions hold.
fn open_run(spec: &Spec, plan: &Plan, src: &mut dyn Source, dst: &mut dyn Destination) -> Result<(RunRecord, bool)> {
    if let Some(last) = dst.runs()?.pop()
        && adapter::status(&dst.events(&last.run_id)?) == RunStatus::Incomplete
    {
        if last.spec_hash != spec.hash || last.plan_hash != plan.hash {
            let what = if last.spec_hash != spec.hash {
                "specification"
            } else {
                "schema (plan)"
            };
            let mut msg = format!(
                "run {} is incomplete and was started with a different {what}",
                last.run_id
            );
            if last.spec_hash != spec.hash {
                msg.push_str(&changed_lines(&last.spec_text, &spec.text));
            }
            return Err(Error::precondition(msg).with_hint(format!(
                "restore the original, or give it up with `weftcheck abandon --run {}`",
                last.run_id
            )));
        }
        dst.append_event(&EventRecord::new(&last.run_id, "resumed", None, ""))?;
        return Ok((last, true));
    }
    if !spec.run.allow_nonempty_destination {
        for t in &plan.targets {
            if !dst.is_empty(&t.name)? {
                return Err(Error::precondition(format!("destination table {:?} is not empty", t.name)).with_hint(
                    "Weftcheck only inserts and never deletes: empty it yourself, or set allow_nonempty_destination = true if its rows cannot collide",
                ));
            }
        }
    }
    for (i, t) in plan.targets.iter().enumerate() {
        if spec.targets[i].source_key.is_some() && !src.key_is_unique(t)? {
            return Err(Error::precondition(format!(
                "the declared source_key of target {:?} is not unique in {:?}",
                t.name, t.source.name
            )));
        }
    }
    let run = RunRecord {
        run_id: adapter::hex(&adapter::random_key()?[..16]),
        created_at: String::new(),
        spec_hash: spec.hash.clone(),
        plan_hash: plan.hash.clone(),
        spec_text: spec.text.clone(),
        tool_version: crate::VERSION.into(),
        source: spec.source.describe(),
        destination: spec.destination.describe(),
        fingerprint_key: adapter::hex(&adapter::random_key()?),
    };
    dst.create_run(&run)?;
    dst.append_event(&EventRecord::new(&run.run_id, "started", None, ""))?;
    Ok((run, false))
}

#[allow(clippy::too_many_arguments)]
fn copy_target(
    spec: &Spec,
    plan: &Plan,
    t: &TargetPlan,
    run_id: &str,
    key: &[u8; 32],
    src: &mut dyn Source,
    dst: &mut dyn Destination,
    events: &mut dyn EventSink,
) -> Result<TargetReport> {
    let done = dst
        .events(run_id)?
        .iter()
        .any(|e| e.event == "target_completed" && e.target.as_deref() == Some(t.name.as_str()));
    let previous = dst.batches(run_id, &t.name)?;
    let mut report = TargetReport {
        name: t.name.clone(),
        ..Default::default()
    };
    let mut rejected_in_run: i64 = 0;
    for b in &previous {
        report.read += b.read;
        report.written += b.written;
        report.filtered += b.filtered;
        report.rejected += b.rejected;
        report.batches += 1;
    }
    // max_rejected_rows applies to the whole run, across targets.
    for other in &plan.targets {
        rejected_in_run += dst
            .batches(run_id, &other.name)?
            .iter()
            .map(|b| b.rejected)
            .sum::<i64>();
    }
    if done {
        return Ok(report);
    }
    let mut after_text = previous.last().map(|b| b.high.clone());
    let mut seq = previous.last().map(|b| b.seq + 1).unwrap_or(1);
    let refs = PlanRefs { plan };
    loop {
        let after = after_text.as_ref().map(|k| adapter::key_values(t, k)).transpose()?;
        let rows = src.page(t, after.as_deref(), spec.run.batch_size)?;
        let Some(last) = rows.last() else { break };
        let high = adapter::key_text(&t.source_key.iter().map(|&i| last[i].clone()).collect::<Vec<_>>());

        let mut fp = Fingerprint::new(key);
        let mut out = Vec::with_capacity(rows.len());
        let mut rejects = Vec::new();
        let mut filtered = 0;
        for row in &rows {
            fp.add(t, row);
            match t.transform(row, &refs as &dyn RefEval, plan.dest_engine) {
                Ok(Outcome::Row(v)) => out.push(v),
                Ok(Outcome::Filtered) => filtered += 1,
                Err(e) => match spec.run.on_row_error {
                    RowErrorPolicy::Fail => {
                        return Err(Error::new(ErrorKind::RowError, format!("target {:?}, batch {seq}: {}", t.name, e.message)).with_hint(
                            "nothing from this batch was written; fix the spec or the data and run again to resume, or set on_row_error = \"reject\"",
                        ));
                    }
                    RowErrorPolicy::Reject => {
                        let k: Vec<_> = t.source_key.iter().map(|&i| row[i].clone()).collect();
                        rejects.push(Reject {
                            key: adapter::key_text(&k),
                            message: e.message,
                        });
                    }
                },
            }
        }
        rejected_in_run += rejects.len() as i64;
        if rejected_in_run > spec.run.max_rejected_rows as i64 {
            return Err(Error::new(ErrorKind::RowError, format!("more than {} rows rejected in this run", spec.run.max_rejected_rows))
                .with_hint("see `weftcheck history` for the rejected keys and reasons; raise max_rejected_rows only if they are expected"));
        }
        let b = BatchRecord {
            run_id: run_id.into(),
            target: t.name.clone(),
            seq,
            low: after_text.clone(),
            high: high.clone(),
            read: rows.len() as i64,
            written: out.len() as i64,
            filtered,
            rejected: rejects.len() as i64,
            fingerprint: fp.finish(),
        };
        failpoint("before_write_batch");
        dst.write_batch(t, &out, &rejects, &b)?;
        failpoint("after_write_batch");
        report.read += b.read;
        report.written += b.written;
        report.filtered += b.filtered;
        report.rejected += b.rejected;
        report.batches += 1;
        events.emit(
            Event::new("batch_committed")
                .field("target", t.name.clone())
                .field("seq", seq)
                .field("rows_read", b.read)
                .field("rows_written", b.written)
                .field("rows_rejected", b.rejected),
        );
        after_text = Some(high);
        seq += 1;
        if rows.len() < spec.run.batch_size {
            break;
        }
    }
    dst.append_event(&EventRecord::new(run_id, "target_completed", Some(&t.name), ""))?;
    events.emit(
        Event::new("target_completed")
            .field("target", t.name.clone())
            .field("rows_written", report.written),
    );
    Ok(report)
}

/// The lines only in `old` (`-`) and only in `new` (`+`), in file order, at most 20 of each: enough to see what
/// changed without a diff algorithm. The spec holds no secrets (a URL with a password is refused).
fn changed_lines(old: &str, new: &str) -> String {
    let only = |a: &str, b: &str, sign: char| -> Vec<String> {
        let b: std::collections::HashSet<&str> = b.lines().map(str::trim_end).collect();
        a.lines()
            .map(str::trim_end)
            .filter(|l| !l.is_empty() && !b.contains(l))
            .take(20)
            .map(|l| format!("\n  {sign} {l}"))
            .collect()
    };
    let lines = [only(old, new, '-'), only(new, old, '+')].concat();
    if lines.is_empty() {
        "; only blank lines or whitespace at line ends changed".into()
    } else {
        format!("; changed lines:{}", lines.concat())
    }
}

/// Gives up an incomplete run so a new one can start. Rows it wrote stay (Weftcheck never deletes); `by` is
/// recorded in the ledger event.
pub fn abandon(dst: &mut dyn Destination, run_id: &str, by: &str) -> Result<()> {
    dst.lock()?;
    if !dst.runs()?.iter().any(|r| r.run_id == run_id) {
        return Err(Error::precondition(format!("no run {run_id:?} in the ledger")));
    }
    if adapter::status(&dst.events(run_id)?) != RunStatus::Incomplete {
        return Err(Error::precondition(format!(
            "run {run_id} is not incomplete; only an incomplete run can be abandoned"
        )));
    }
    dst.append_event(&EventRecord::new(run_id, "abandoned", None, by))
}

#[cfg(test)]
mod tests {
    #[test]
    fn changed_lines_shows_removed_and_added_lines() {
        let d = super::changed_lines("a = 1\nb = 2\nc = 3\n", "a = 1\nb = 5\nc = 3\nd = 4\n");
        assert_eq!(d, "; changed lines:\n  - b = 2\n  + b = 5\n  + d = 4");
        assert!(super::changed_lines("a\n", "a  \n\n").contains("only blank lines"));
    }
}
