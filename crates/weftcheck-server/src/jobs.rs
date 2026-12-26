//! Jobs: runs and verifications executed by the core engine on worker threads, with events persisted as they
//! happen (progress shown by the dashboard is these events, nothing else). At most one active job per migration;
//! the destination's migration lock still guards against any other writer.

use crate::api::Shared;
use crate::specs;
use crate::store::{self, now};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as J, json};
use std::sync::Arc;
use tokio::sync::{Notify, Semaphore};
use weftcheck_core::events::{Event, EventSink};
use weftcheck_core::{plan, run, verify};

pub struct Queue {
    notify: Notify,
    slots: Arc<Semaphore>,
}

impl Queue {
    pub fn new(max_jobs: usize) -> Queue {
        Queue {
            notify: Notify::new(),
            slots: Arc::new(Semaphore::new(max_jobs)),
        }
    }
    pub fn wake(&self) {
        self.notify.notify_one();
    }
    pub fn running(&self, max: usize) -> usize {
        max - self.slots.available_permits()
    }
}

pub enum Enqueued {
    Job(i64),
    /// Another job of this migration is queued or running.
    Busy(i64),
}

/// Queues a job unless the migration already has an active one (checked and inserted in one transaction).
pub fn enqueue(
    c: &mut Connection,
    migration_id: i64,
    kind: &str,
    by: &str,
    schedule_id: Option<i64>,
) -> rusqlite::Result<Enqueued> {
    let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let active: Option<i64> = tx
        .query_row(
            "SELECT id FROM jobs WHERE migration_id = ?1 AND status IN ('queued', 'running') ORDER BY id LIMIT 1",
            [migration_id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = active {
        return Ok(Enqueued::Busy(id));
    }
    tx.execute(
        "INSERT INTO jobs (migration_id, migration_name, kind, status, requested_by, schedule_id, created_at)
         SELECT id, name, ?2, 'queued', ?3, ?4, ?5 FROM migrations WHERE id = ?1",
        params![migration_id, kind, by, schedule_id, now()],
    )?;
    let id = tx.last_insert_rowid();
    tx.commit()?;
    Ok(Enqueued::Job(id))
}

/// At start: jobs left running by a previous process did not finish. Their runs are resumable.
pub fn recover(c: &Connection) -> rusqlite::Result<usize> {
    c.execute(
        "UPDATE jobs SET status = 'interrupted', finished_at = ?1,
         error = 'the server stopped while this job was running; nothing is lost: a new run resumes from the last committed batch'
         WHERE status = 'running'",
        [now()],
    )
}

pub async fn worker(state: Shared) {
    loop {
        loop {
            let Ok(permit) = state.queue.slots.clone().acquire_owned().await else {
                return;
            };
            let claimed = {
                let db = state.db();
                db.query_row(
                    "UPDATE jobs SET status = 'running', started_at = ?1
                     WHERE id = (SELECT id FROM jobs WHERE status = 'queued' ORDER BY id LIMIT 1) RETURNING id",
                    [now()],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
            };
            match claimed {
                Ok(Some(id)) => {
                    let st = state.clone();
                    tokio::task::spawn_blocking(move || {
                        execute(&st, id);
                        drop(permit);
                        st.queue.wake();
                    });
                }
                Ok(None) => break,
                Err(e) => {
                    eprintln!("weftcheck-server: cannot claim a job: {e}");
                    break;
                }
            }
        }
        tokio::select! {
            _ = state.queue.notify.notified() => {}
            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
        }
    }
}

/// Persists each event in order; fields come from the core, which never puts row values in events.
struct JobSink {
    db: Connection,
    job: i64,
    seq: i64,
}

impl JobSink {
    fn record(&mut self, level: &str, name: &str, fields: J) {
        self.seq += 1;
        if let Err(e) = self.db.execute(
            "INSERT INTO job_events (job_id, seq, at, level, name, fields) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![self.job, self.seq, now(), level, name, fields.to_string()],
        ) {
            eprintln!("weftcheck-server: job {}: cannot record event {name}: {e}", self.job);
        }
    }
}

impl EventSink for JobSink {
    fn emit(&mut self, e: Event) {
        let level = if e.name == "retry" { "warn" } else { "info" };
        self.record(level, e.name, J::Object(e.fields));
    }
}

struct Outcome {
    status: &'static str,
    run_id: Option<String>,
    spec_hash: Option<String>,
    rows_written: Option<i64>,
    summary: Option<J>,
    report: Option<J>,
    error: Option<String>,
}

fn execute(state: &Shared, job: i64) {
    let db = match store::open(&state.db_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("weftcheck-server: job {job}: cannot open the state database: {e}");
            return;
        }
    };
    let mut sink = JobSink { db, job, seq: 0 };
    let o = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| perform(state, job, &mut sink)))
        .unwrap_or_else(|_| Outcome::failed("internal error (a bug in Weftcheck); see the server output".into()));
    let level = if o.status == "succeeded" { "info" } else { "error" };
    sink.record(level, "job_finished", json!({ "status": o.status, "error": o.error }));
    let res = sink.db.execute(
        "UPDATE jobs SET status = ?1, finished_at = ?2, run_id = coalesce(?3, run_id), spec_hash = coalesce(?4, spec_hash),
         rows_written = ?5, summary = ?6, report = ?7, error = ?8 WHERE id = ?9",
        params![
            o.status,
            now(),
            o.run_id,
            o.spec_hash,
            o.rows_written,
            o.summary.map(|s| s.to_string()),
            o.report.map(|r| r.to_string()),
            o.error,
            job
        ],
    );
    if let Err(e) = res {
        eprintln!("weftcheck-server: job {job}: cannot record the outcome: {e}");
    }
    let _ = sink.db.execute(
        "UPDATE schedules SET last_outcome = ?1 WHERE id = (SELECT schedule_id FROM jobs WHERE id = ?2)",
        params![format!("job {job} {}", o.status), job],
    );
}

impl Outcome {
    fn failed(error: String) -> Outcome {
        Outcome {
            status: "failed",
            run_id: None,
            spec_hash: None,
            rows_written: None,
            summary: None,
            report: None,
            error: Some(error),
        }
    }
}

fn perform(state: &Shared, job: i64, sink: &mut JobSink) -> Outcome {
    let loaded = sink
        .db
        .query_row("SELECT migration_id, kind FROM jobs WHERE id = ?1", [job], |r| {
            Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())
        .and_then(|(m, kind)| {
            let m = m.ok_or("the migration was deleted")?;
            let (_, body, src, dst) = specs::load_migration(&sink.db, m)
                .map_err(|e| e.to_string())?
                .ok_or("the migration was deleted")?;
            Ok((kind, body, src, dst))
        });
    let (kind, body, src, dst) = match loaded {
        Ok(v) => v,
        Err(e) => return Outcome::failed(e),
    };
    let spec = match specs::build(&state.vault, &state.settings.data_dir, &body, &src, &dst) {
        Ok(s) => s,
        Err(specs::BuildError::Body(m) | specs::BuildError::Secret(m)) => return Outcome::failed(m),
        Err(specs::BuildError::Spec(e)) => return Outcome::failed(e.to_string()),
    };
    sink.record(
        "info",
        "job_started",
        json!({ "kind": kind, "source": spec.source.describe(), "destination": spec.destination.describe() }),
    );
    let mut o = Outcome::failed(String::new());
    o.spec_hash = Some(spec.hash.clone());
    let result = (|| -> weftcheck_core::Result<Outcome> {
        let mut s = weftcheck_connectors::open_source(&spec.source)?;
        let mut d = weftcheck_connectors::open_destination(&spec.destination)?;
        let (sd, dd) = (s.discover()?, d.discover()?);
        let p = plan::compile(&spec, &sd, &dd)?;
        sink.record(
            "info",
            "plan_compiled",
            json!({ "plan_hash": p.hash, "targets": p.targets.len(), "warnings": p.warnings.len() }),
        );
        let mut o = Outcome::failed(String::new());
        o.spec_hash = Some(spec.hash.clone());
        let run_id = if kind == "run" {
            let r = run::run(&spec, &p, s.as_mut(), d.as_mut(), sink)?;
            let targets: Vec<J> = r.targets.iter().map(|t| json!({"name": t.name, "read": t.read, "written": t.written, "filtered": t.filtered, "rejected": t.rejected, "batches": t.batches})).collect();
            o.rows_written = Some(r.targets.iter().map(|t| t.written).sum());
            o.summary = Some(
                json!({ "run_id": r.run_id, "resumed": r.resumed, "targets": targets, "copy_duration_ms": r.duration_ms as u64 }),
            );
            o.run_id = Some(r.run_id.clone());
            Some(r.run_id)
        } else {
            None
        };
        // Copy completed; the job succeeds only if verification completes and passes.
        o.error = Some("verification did not complete".into());
        let v = verify::verify(&spec, &p, run_id.as_deref(), s.as_mut(), d.as_mut(), sink)?;
        o.run_id = v.report["run_id"].as_str().map(String::from).or(o.run_id);
        let passed = v.status == verify::Status::Passed;
        o.status = if passed { "succeeded" } else { "verification_failed" };
        o.error = (!passed).then(|| format!("verification {}", v.status.as_str()));
        o.report = Some(v.report);
        Ok(o)
    })();
    match result {
        Ok(done) => done,
        Err(e) => {
            o.error = Some(e.to_string());
            o
        }
    }
}

/// Starts due schedules. A due schedule whose migration still has an active job is skipped, never stacked.
pub async fn scheduler(state: Shared) {
    loop {
        if let Err(e) = tick(&state) {
            eprintln!("weftcheck-server: scheduler: {e}");
        }
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    }
}

pub fn tick(state: &Shared) -> rusqlite::Result<()> {
    let t = now();
    let due: Vec<(i64, i64, String, i64)> = {
        let db = state.db();
        let mut st = db.prepare(
            "SELECT id, migration_id, kind, interval_minutes FROM schedules WHERE enabled = 1 AND next_run_at <= ?1",
        )?;
        st.query_map([t], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (id, migration, kind, every) in due {
        let mut db = state.db();
        let (outcome, job) = match enqueue(&mut db, migration, &kind, &format!("schedule {id}"), Some(id))? {
            Enqueued::Job(j) => (format!("job {j} queued"), Some(j)),
            Enqueued::Busy(j) => (format!("skipped: job {j} of this migration was still active"), None),
        };
        // The next run is one interval from now: missed slots are not replayed in a burst.
        db.execute(
            "UPDATE schedules SET next_run_at = ?1, last_outcome = ?2, last_job_id = coalesce(?3, last_job_id) WHERE id = ?4",
            params![t + every * 60, outcome, job, id],
        )?;
        store::audit(
            &db,
            store::Audit {
                actor: Some("scheduler"),
                action: "schedule_fire",
                target: Some(format!("schedule {id}")),
                outcome: "ok",
                ip: None,
                detail: Some(outcome),
            },
        );
        drop(db);
        state.queue.wake();
    }
    Ok(())
}
