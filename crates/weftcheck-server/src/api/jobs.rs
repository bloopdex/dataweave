//! Jobs (with their persisted events, a live SSE stream and reports) and schedules.

use super::{ApiError, ApiResult, Auth, Body, Page, Q, Role, Shared, confirmed, paged};
use crate::store::{self, Audit, audit, iso, iso_opt};
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch};
use axum::{Json, Router};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value as J, json};
use std::convert::Infallible;

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/jobs", get(list))
        .route("/jobs/{id}", get(one))
        .route("/jobs/{id}/events", get(events))
        .route("/jobs/{id}/stream", get(stream))
        .route("/jobs/{id}/report", get(report))
        .route("/events", get(all_events))
        .route("/schedules", get(list_schedules).post(create_schedule))
        .route("/schedules/{id}", patch(update_schedule).delete(delete_schedule))
}

pub const JOB_COLS: &str = "id, migration_id, migration_name, kind, status, requested_by, schedule_id, created_at, started_at, finished_at, run_id, rows_written, error,
    json_extract(report, '$.outcome'), report IS NOT NULL";

pub fn job_json(r: &rusqlite::Row) -> rusqlite::Result<J> {
    let (started, finished): (Option<i64>, Option<i64>) = (r.get(8)?, r.get(9)?);
    Ok(json!({
        "id": r.get::<_, i64>(0)?, "migration_id": r.get::<_, Option<i64>>(1)?, "migration_name": r.get::<_, String>(2)?,
        "kind": r.get::<_, String>(3)?, "status": r.get::<_, String>(4)?, "requested_by": r.get::<_, String>(5)?,
        "schedule_id": r.get::<_, Option<i64>>(6)?, "created_at": iso(r.get(7)?), "started_at": iso_opt(started),
        "finished_at": iso_opt(finished), "duration_s": started.zip(finished).map(|(s, f)| f - s),
        "run_id": r.get::<_, Option<String>>(10)?, "rows_written": r.get::<_, Option<i64>>(11)?,
        "error": r.get::<_, Option<String>>(12)?, "verification": r.get::<_, Option<String>>(13)?,
        "has_report": r.get::<_, bool>(14)?,
    }))
}

#[derive(Deserialize)]
struct JobFilter {
    migration_id: Option<i64>,
    status: Option<String>,
    kind: Option<String>,
    /// Only jobs that completed a verification (true) or did not (false).
    has_report: Option<bool>,
    // Not `#[serde(flatten)] Page`: serde_urlencoded cannot parse numbers through flatten.
    limit: Option<u32>,
    cursor: Option<i64>,
}

async fn list(State(s): State<Shared>, _a: Auth, Q(f): Q<JobFilter>) -> ApiResult<Json<J>> {
    let db = s.db();
    let page = Page {
        limit: f.limit,
        cursor: f.cursor,
    };
    let lim = page.limit();
    let mut st = db.prepare(&format!(
        "SELECT {JOB_COLS} FROM jobs WHERE id < ?1 AND (?2 IS NULL OR migration_id = ?2) AND (?3 IS NULL OR status = ?3)
         AND (?4 IS NULL OR kind = ?4) AND (?6 IS NULL OR (report IS NOT NULL) = ?6) ORDER BY id DESC LIMIT ?5"
    ))?;
    let items = st
        .query_map(
            params![page.before(), f.migration_id, f.status, f.kind, lim + 1, f.has_report],
            |r| Ok((r.get::<_, i64>(0)?, job_json(r)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(paged(items, lim))
}

async fn one(State(s): State<Shared>, _a: Auth, Path(id): Path<i64>) -> ApiResult<Json<J>> {
    let db = s.db();
    let mut j = db
        .query_row(
            &format!("SELECT {JOB_COLS}, summary FROM jobs WHERE id = ?1"),
            [id],
            |r| {
                let mut j = job_json(r)?;
                j["summary"] = r
                    .get::<_, Option<String>>(15)?
                    .and_then(|t| serde_json::from_str(&t).ok())
                    .unwrap_or(J::Null);
                Ok(j)
            },
        )
        .optional()?
        .ok_or_else(|| ApiError::not_found("job"))?;
    j["progress"] = progress(&db, id)?;
    Ok(Json(j))
}

/// Per-target totals from the committed-batch events recorded so far (the real progress of a running copy).
fn progress(db: &rusqlite::Connection, job: i64) -> ApiResult<J> {
    let mut st = db.prepare(
        "SELECT json_extract(fields, '$.target'), sum(json_extract(fields, '$.rows_read')), sum(json_extract(fields, '$.rows_written')),
                sum(json_extract(fields, '$.rows_rejected')), count(*)
         FROM job_events WHERE job_id = ?1 AND name = 'batch_committed' GROUP BY 1 ORDER BY min(seq)",
    )?;
    let rows = st
        .query_map([job], |r| {
            Ok(json!({ "target": r.get::<_, Option<String>>(0)?, "rows_read": r.get::<_, Option<i64>>(1)?,
                       "rows_written": r.get::<_, Option<i64>>(2)?, "rows_rejected": r.get::<_, Option<i64>>(3)?, "batches": r.get::<_, i64>(4)? }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(J::Array(rows))
}

fn event_json(r: &rusqlite::Row) -> rusqlite::Result<J> {
    Ok(json!({
        "seq": r.get::<_, i64>(0)?, "at": iso(r.get(1)?), "level": r.get::<_, String>(2)?, "name": r.get::<_, String>(3)?,
        "fields": serde_json::from_str::<J>(&r.get::<_, String>(4)?).unwrap_or(J::Null),
    }))
}

#[derive(Deserialize)]
struct After {
    after: Option<i64>,
    limit: Option<u32>,
}

async fn events(State(s): State<Shared>, _a: Auth, Path(id): Path<i64>, Q(q): Q<After>) -> ApiResult<Json<J>> {
    let db = s.db();
    let lim = q.limit.unwrap_or(500).clamp(1, 2000) as i64;
    let mut st = db.prepare(
        "SELECT seq, at, level, name, fields FROM job_events WHERE job_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
    )?;
    let items = st
        .query_map(params![id, q.after.unwrap_or(0), lim], event_json)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Json(json!({ "items": items })))
}

/// Server-sent events: the job's events as they are recorded, then `end` once the job has finished.
async fn stream(
    State(s): State<Shared>,
    _a: Auth,
    Path(id): Path<i64>,
    headers: axum::http::HeaderMap,
) -> ApiResult<Response> {
    s.db()
        .query_row("SELECT 1 FROM jobs WHERE id = ?1", [id], |_| Ok(()))
        .optional()?
        .ok_or_else(|| ApiError::not_found("job"))?;
    let start = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let st = s.clone();
    // shortcut: polls the state database every second (events are rows); a broadcast channel would cut latency.
    let body = futures_util::stream::unfold((start, false), move |(after, done)| {
        let st = st.clone();
        async move {
            if done {
                return None;
            }
            loop {
                let fetched = {
                    let db = st.db();
                    let rows: rusqlite::Result<Vec<(i64, J)>> = db
                        .prepare("SELECT seq, at, level, name, fields FROM job_events WHERE job_id = ?1 AND seq > ?2 ORDER BY seq LIMIT 200")
                        .and_then(|mut q| q.query_map(params![id, after], |r| Ok((r.get::<_, i64>(0)?, event_json(r)?)))?.collect());
                    let status: rusqlite::Result<String> =
                        db.query_row("SELECT status FROM jobs WHERE id = ?1", [id], |r| r.get(0));
                    (rows, status)
                };
                match fetched {
                    (Ok(rows), _) if !rows.is_empty() => {
                        let last = rows.last().map_or(after, |r| r.0);
                        let data = J::Array(rows.into_iter().map(|r| r.1).collect());
                        let ev = SseEvent::default()
                            .event("events")
                            .id(last.to_string())
                            .data(data.to_string());
                        return Some((Ok::<_, Infallible>(ev), (last, false)));
                    }
                    (Ok(_), Ok(status)) if !matches!(status.as_str(), "queued" | "running") => {
                        let ev = SseEvent::default()
                            .event("end")
                            .data(json!({ "status": status }).to_string());
                        return Some((Ok(ev), (after, true)));
                    }
                    (Err(_), _) | (_, Err(_)) => {
                        let ev = SseEvent::default()
                            .event("end")
                            .data(json!({ "status": "unknown" }).to_string());
                        return Some((Ok(ev), (after, true)));
                    }
                    _ => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
                }
            }
        }
    });
    Ok(Sse::new(body).keep_alive(KeepAlive::default()).into_response())
}

#[derive(Deserialize)]
struct Format {
    format: Option<String>,
}

/// The verification report as JSON (the `weftcheck.verification/v1` document), CSV (one line per finding) or a
/// self-contained HTML page. Reports name keys and columns, never row values.
async fn report(State(s): State<Shared>, _a: Auth, Path(id): Path<i64>, Q(f): Q<Format>) -> ApiResult<Response> {
    let (name, report): (String, Option<String>) = s
        .db()
        .query_row("SELECT migration_name, report FROM jobs WHERE id = ?1", [id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .ok_or_else(|| ApiError::not_found("job"))?;
    let report: J = report
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| ApiError::not_found("verification report (the job has not completed a verification)"))?;
    let base: String = format!("weftcheck-job-{id}");
    let (ctype, ext, body) = match f.format.as_deref().unwrap_or("json") {
        "json" => ("application/json", "json", format!("{report:#}\n")),
        "csv" => ("text/csv; charset=utf-8", "csv", crate::reports::csv(&report)),
        "html" => (
            "text/html; charset=utf-8",
            "html",
            crate::reports::html(&name, id, &report),
        ),
        _ => return Err(ApiError::bad_request("format must be json, csv or html")),
    };
    Ok((
        [
            (header::CONTENT_TYPE, ctype.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{base}.{ext}\""),
            ),
        ],
        body,
    )
        .into_response())
}

#[derive(Deserialize)]
struct EventFilter {
    level: Option<String>,
    limit: Option<u32>,
    cursor: Option<i64>,
}

/// Recent events of all jobs, newest first (the monitoring page's log).
async fn all_events(State(s): State<Shared>, _a: Auth, Q(f): Q<EventFilter>) -> ApiResult<Json<J>> {
    let db = s.db();
    let page = Page {
        limit: f.limit,
        cursor: f.cursor,
    };
    let lim = page.limit();
    let mut st = db.prepare(
        "SELECT e.rowid, e.job_id, j.migration_name, e.seq, e.at, e.level, e.name, e.fields FROM job_events e JOIN jobs j ON j.id = e.job_id
         WHERE e.rowid < ?1 AND (?2 IS NULL OR e.level = ?2) ORDER BY e.rowid DESC LIMIT ?3",
    )?;
    let items = st
        .query_map(params![page.before(), f.level, lim + 1], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                json!({ "job_id": r.get::<_, i64>(1)?, "migration_name": r.get::<_, String>(2)?, "seq": r.get::<_, i64>(3)?,
                        "at": iso(r.get(4)?), "level": r.get::<_, String>(5)?, "name": r.get::<_, String>(6)?,
                        "fields": serde_json::from_str::<J>(&r.get::<_, String>(7)?).unwrap_or(J::Null) }),
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(paged(items, lim))
}

// ---------------------------------------------------------------------------------------------------------- schedules

const SCHEDULE_COLS: &str = "s.id, s.migration_id, m.name, s.kind, s.interval_minutes, s.enabled, s.next_run_at, s.last_job_id, s.last_outcome, s.created_by, s.created_at";

fn schedule_json(r: &rusqlite::Row) -> rusqlite::Result<J> {
    Ok(json!({
        "id": r.get::<_, i64>(0)?, "migration_id": r.get::<_, i64>(1)?, "migration_name": r.get::<_, String>(2)?,
        "kind": r.get::<_, String>(3)?, "interval_minutes": r.get::<_, i64>(4)?, "enabled": r.get::<_, bool>(5)?,
        "next_run_at": iso(r.get(6)?), "last_job_id": r.get::<_, Option<i64>>(7)?, "last_outcome": r.get::<_, Option<String>>(8)?,
        "created_by": r.get::<_, String>(9)?, "created_at": iso(r.get(10)?),
    }))
}

fn schedule(db: &rusqlite::Connection, id: i64) -> ApiResult<J> {
    db.query_row(
        &format!("SELECT {SCHEDULE_COLS} FROM schedules s JOIN migrations m ON m.id = s.migration_id WHERE s.id = ?1"),
        [id],
        schedule_json,
    )
    .optional()?
    .ok_or_else(|| ApiError::not_found("schedule"))
}

async fn list_schedules(State(s): State<Shared>, _a: Auth) -> ApiResult<Json<J>> {
    let db = s.db();
    let mut st = db.prepare(&format!(
        "SELECT {SCHEDULE_COLS} FROM schedules s JOIN migrations m ON m.id = s.migration_id ORDER BY s.next_run_at"
    ))?;
    let items = st.query_map([], schedule_json)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Json(json!({ "items": items })))
}

const MIN_INTERVAL: i64 = 5;
const MAX_INTERVAL: i64 = 60 * 24 * 31;

#[derive(Deserialize)]
struct NewSchedule {
    migration_id: i64,
    kind: String,
    interval_minutes: i64,
    /// For scheduled runs: the migration's name (each scheduled run writes to the destination).
    confirm: Option<String>,
    /// First run; default one interval from now.
    start_in_minutes: Option<i64>,
}

async fn create_schedule(
    State(s): State<Shared>,
    a: Auth,
    Body(r): Body<NewSchedule>,
) -> ApiResult<(StatusCode, Json<J>)> {
    a.require(Role::Operator)?;
    if !(MIN_INTERVAL..=MAX_INTERVAL).contains(&r.interval_minutes) {
        return Err(ApiError::bad_request(format!(
            "interval_minutes must be between {MIN_INTERVAL} and {MAX_INTERVAL}"
        )));
    }
    let db = s.db();
    let name: String = db
        .query_row("SELECT name FROM migrations WHERE id = ?1", [r.migration_id], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or_else(|| ApiError::bad_request("no such migration"))?;
    match r.kind.as_str() {
        "run" => confirmed(&r.confirm, &name)?,
        "verify" => {}
        _ => return Err(ApiError::bad_request("kind must be run or verify")),
    }
    let now = store::now();
    let first = now + r.start_in_minutes.unwrap_or(r.interval_minutes).clamp(0, MAX_INTERVAL) * 60;
    db.execute(
        "INSERT INTO schedules (migration_id, kind, interval_minutes, enabled, next_run_at, created_by, created_at) VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6)",
        params![r.migration_id, r.kind, r.interval_minutes, first, a.username, now],
    )?;
    let id = db.last_insert_rowid();
    audit(
        &db,
        Audit {
            actor: Some(&a.username),
            action: "schedule_create",
            target: Some(format!("migration {name}")),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: Some(format!("{} every {} min", r.kind, r.interval_minutes)),
        },
    );
    Ok((StatusCode::CREATED, Json(schedule(&db, id)?)))
}

#[derive(Deserialize)]
struct ScheduleChange {
    enabled: Option<bool>,
    interval_minutes: Option<i64>,
}

async fn update_schedule(
    State(s): State<Shared>,
    a: Auth,
    Path(id): Path<i64>,
    Body(r): Body<ScheduleChange>,
) -> ApiResult<Json<J>> {
    a.require(Role::Operator)?;
    let db = s.db();
    let cur = schedule(&db, id)?;
    if let Some(i) = r.interval_minutes {
        if !(MIN_INTERVAL..=MAX_INTERVAL).contains(&i) {
            return Err(ApiError::bad_request(format!(
                "interval_minutes must be between {MIN_INTERVAL} and {MAX_INTERVAL}"
            )));
        }
        db.execute(
            "UPDATE schedules SET interval_minutes = ?1, next_run_at = ?2 WHERE id = ?3",
            params![i, store::now() + i * 60, id],
        )?;
    }
    if let Some(e) = r.enabled {
        db.execute("UPDATE schedules SET enabled = ?1 WHERE id = ?2", params![e, id])?;
    }
    audit(
        &db,
        Audit {
            actor: Some(&a.username),
            action: "schedule_update",
            target: Some(format!(
                "schedule {id} ({})",
                cur["migration_name"].as_str().unwrap_or("")
            )),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: Some(format!("enabled {:?}, interval {:?}", r.enabled, r.interval_minutes)),
        },
    );
    Ok(Json(schedule(&db, id)?))
}

async fn delete_schedule(State(s): State<Shared>, a: Auth, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    a.require(Role::Operator)?;
    let db = s.db();
    let cur = schedule(&db, id)?;
    db.execute("DELETE FROM schedules WHERE id = ?1", [id])?;
    audit(
        &db,
        Audit {
            actor: Some(&a.username),
            action: "schedule_delete",
            target: Some(format!(
                "schedule {id} ({})",
                cur["migration_name"].as_str().unwrap_or("")
            )),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: None,
        },
    );
    Ok(StatusCode::NO_CONTENT)
}
