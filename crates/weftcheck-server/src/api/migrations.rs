//! Migrations: a mapping body plus source and destination connections. Validation, planning (the dry run) and
//! preview use the core compiler and expression engine, the same code `weftcheck check|plan|run` uses.

use super::{ApiError, ApiResult, Auth, Body, Role, Shared, blocking, confirmed, diagnostics};
use crate::jobs::{self, Enqueued};
use crate::specs::{self, StoredConnection};
use crate::store::{self, Audit, audit, iso, iso_opt};
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value as J, json};
use weftcheck_core::plan::{self, Outcome, PlanRefs};

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/migrations", get(list).post(create))
        .route("/migrations/{id}", get(one).put(update).delete(remove))
        .route("/migrations/{id}/validate", post(validate))
        .route("/migrations/{id}/plan", post(plan_cmd))
        .route("/migrations/{id}/preview", post(preview))
        .route("/migrations/{id}/export", get(export))
        .route("/migrations/{id}/history", get(history))
        .route("/migrations/{id}/runs/{run_id}/abandon", post(abandon))
        .route("/migrations/{id}/jobs", post(start_job))
}

pub const TEMPLATE: &str = r#"version = 1

[run]
batch_size = 5000
on_row_error = "fail"        # or "reject": record the row's key and continue (max_rejected_rows)

[[target]]
table = "customers"          # destination table
from = "customers"           # source table

[target.columns]
id = "id"
email = "lower(email)"
"#;

const COLS: &str =
    "m.id, m.name, m.source_id, sc.name, sc.engine, m.destination_id, dc.name, dc.engine, m.created_at, m.updated_at,
    (SELECT j.status FROM jobs j WHERE j.migration_id = m.id ORDER BY j.id DESC LIMIT 1),
    (SELECT j.finished_at FROM jobs j WHERE j.migration_id = m.id ORDER BY j.id DESC LIMIT 1),
    (SELECT count(*) FROM schedules s WHERE s.migration_id = m.id AND s.enabled = 1)";
const FROM: &str =
    "migrations m JOIN connections sc ON sc.id = m.source_id JOIN connections dc ON dc.id = m.destination_id";

fn row_json(r: &rusqlite::Row) -> rusqlite::Result<J> {
    Ok(json!({
        "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?,
        "source": { "id": r.get::<_, i64>(2)?, "name": r.get::<_, String>(3)?, "engine": r.get::<_, String>(4)? },
        "destination": { "id": r.get::<_, i64>(5)?, "name": r.get::<_, String>(6)?, "engine": r.get::<_, String>(7)? },
        "created_at": iso(r.get(8)?), "updated_at": iso(r.get(9)?),
        "last_job_status": r.get::<_, Option<String>>(10)?, "last_job_finished_at": iso_opt(r.get(11)?),
        "active_schedules": r.get::<_, i64>(12)?,
    }))
}

fn get_json(db: &rusqlite::Connection, id: i64) -> ApiResult<J> {
    let mut m = db
        .query_row(
            &format!("SELECT {COLS}, m.body FROM {FROM} WHERE m.id = ?1"),
            [id],
            |r| {
                let mut j = row_json(r)?;
                j["body"] = r.get::<_, String>(13)?.into();
                Ok(j)
            },
        )
        .optional()?
        .ok_or_else(|| ApiError::not_found("migration"))?;
    let (s, d) = (
        m["source"]["engine"].as_str().unwrap_or(""),
        m["destination"]["engine"].as_str().unwrap_or(""),
    );
    m["path_supported"] = json!(path_supported(s, d));
    Ok(m)
}

fn path_supported(s: &str, d: &str) -> bool {
    let e = |x: &str| {
        weftcheck_core::model::Engine::ALL
            .iter()
            .copied()
            .find(|e| e.to_string() == x)
    };
    matches!((e(s), e(d)), (Some(s), Some(d)) if weftcheck_core::compat::check(s, d).is_ok())
}

async fn list(State(s): State<Shared>, _a: Auth) -> ApiResult<Json<J>> {
    let db = s.db();
    let mut st = db.prepare(&format!("SELECT {COLS} FROM {FROM} ORDER BY m.name"))?;
    let items = st.query_map([], row_json)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Json(json!({ "items": items, "template": TEMPLATE })))
}

async fn one(State(s): State<Shared>, _a: Auth, Path(id): Path<i64>) -> ApiResult<Json<J>> {
    Ok(Json(get_json(&s.db(), id)?))
}

#[derive(Deserialize)]
struct Save {
    name: String,
    source_id: i64,
    destination_id: i64,
    body: String,
}

fn check_save(db: &rusqlite::Connection, r: &Save) -> ApiResult<()> {
    let n = r.name.trim();
    if n.is_empty() || n.len() > 64 || n != r.name {
        return Err(ApiError::bad_request(
            "name must be 1–64 characters without leading or trailing spaces",
        ));
    }
    specs::check_body(&r.body).map_err(ApiError::bad_request)?;
    let engine = |id: i64| -> ApiResult<String> {
        db.query_row("SELECT engine FROM connections WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| ApiError::bad_request(format!("connection {id} does not exist")))
    };
    let (se, de) = (engine(r.source_id)?, engine(r.destination_id)?);
    if !path_supported(&se, &de) {
        return Err(ApiError::bad_request(format!(
            "{se} → {de} is not in the tested compatibility matrix (GET /api/v1/connectors)"
        )));
    }
    Ok(())
}

async fn create(State(s): State<Shared>, a: Auth, Body(r): Body<Save>) -> ApiResult<(StatusCode, Json<J>)> {
    a.require(Role::Operator)?;
    let db = s.db();
    check_save(&db, &r)?;
    let now = store::now();
    let res = db.execute(
        "INSERT INTO migrations (name, source_id, destination_id, body, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        params![r.name, r.source_id, r.destination_id, r.body, now],
    );
    if let Err(rusqlite::Error::SqliteFailure(f, _)) = &res
        && f.code == rusqlite::ErrorCode::ConstraintViolation
    {
        return Err(ApiError::conflict(format!("a migration named {:?} exists", r.name)));
    }
    res?;
    let id = db.last_insert_rowid();
    audit(
        &db,
        Audit {
            actor: Some(&a.username),
            action: "migration_create",
            target: Some(format!("migration {}", r.name)),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: None,
        },
    );
    Ok((StatusCode::CREATED, Json(get_json(&db, id)?)))
}

async fn update(State(s): State<Shared>, a: Auth, Path(id): Path<i64>, Body(r): Body<Save>) -> ApiResult<Json<J>> {
    a.require(Role::Operator)?;
    let db = s.db();
    get_json(&db, id)?;
    check_save(&db, &r)?;
    let active: i64 = db.query_row(
        "SELECT count(*) FROM jobs WHERE migration_id = ?1 AND status IN ('queued','running')",
        [id],
        |r| r.get(0),
    )?;
    if active > 0 {
        return Err(ApiError::conflict(
            "a job of this migration is active; wait for it to finish before changing the mapping",
        ));
    }
    let res = db.execute(
        "UPDATE migrations SET name = ?1, source_id = ?2, destination_id = ?3, body = ?4, updated_at = ?5 WHERE id = ?6",
        params![r.name, r.source_id, r.destination_id, r.body, store::now(), id],
    );
    if let Err(rusqlite::Error::SqliteFailure(f, _)) = &res
        && f.code == rusqlite::ErrorCode::ConstraintViolation
    {
        return Err(ApiError::conflict(format!("a migration named {:?} exists", r.name)));
    }
    res?;
    audit(
        &db,
        Audit {
            actor: Some(&a.username),
            action: "migration_update",
            target: Some(format!("migration {}", r.name)),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: None,
        },
    );
    Ok(Json(get_json(&db, id)?))
}

#[derive(Deserialize)]
struct Confirm {
    confirm: Option<String>,
}

async fn remove(
    State(s): State<Shared>,
    a: Auth,
    Path(id): Path<i64>,
    Body(r): Body<Confirm>,
) -> ApiResult<StatusCode> {
    a.require(Role::Operator)?;
    let db = s.db();
    let m = get_json(&db, id)?;
    let name = m["name"].as_str().unwrap_or_default().to_string();
    confirmed(&r.confirm, &name)?;
    let active: i64 = db.query_row(
        "SELECT count(*) FROM jobs WHERE migration_id = ?1 AND status IN ('queued','running')",
        [id],
        |r| r.get(0),
    )?;
    if active > 0 {
        return Err(ApiError::conflict("a job of this migration is active"));
    }
    db.execute("DELETE FROM migrations WHERE id = ?1", [id])?;
    audit(
        &db,
        Audit {
            actor: Some(&a.username),
            action: "migration_delete",
            target: Some(format!("migration {name}")),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: Some("job history kept; schedules removed; no database was changed".into()),
        },
    );
    Ok(StatusCode::NO_CONTENT)
}

/// An unsaved body from the Studio, or the stored one.
#[derive(Deserialize, Default)]
struct Draft {
    body: Option<String>,
}

struct Loaded {
    name: String,
    body: String,
    src: StoredConnection,
    dst: StoredConnection,
}

fn load(s: &Shared, id: i64, draft: Option<String>) -> ApiResult<Loaded> {
    let (name, body, src, dst) = specs::load_migration(&s.db(), id)?.ok_or_else(|| ApiError::not_found("migration"))?;
    Ok(Loaded {
        name,
        body: draft.unwrap_or(body),
        src,
        dst,
    })
}

/// Parses the composed spec without connecting: syntax, structure, expression checks happen at plan time.
async fn validate(State(s): State<Shared>, a: Auth, Path(id): Path<i64>, Body(d): Body<Draft>) -> ApiResult<Json<J>> {
    a.require(Role::Viewer)?;
    let l = load(&s, id, d.body)?;
    let lines = l.body.lines().count();
    let res = specs::build(&s.vault, &s.settings.data_dir, &l.body, &l.src, &l.dst);
    Ok(Json(match res {
        Ok(spec) => json!({ "valid": true, "diagnostics": [], "spec_hash": spec.hash, "body_lines": lines }),
        Err(specs::BuildError::Spec(e)) => {
            json!({ "valid": false, "diagnostics": diagnostics(&e.diagnostics), "message": e.to_string(), "body_lines": lines })
        }
        Err(specs::BuildError::Body(m)) => {
            json!({ "valid": false, "diagnostics": [], "message": m, "body_lines": lines })
        }
        Err(specs::BuildError::Secret(m)) => return Err(ApiError::internal(m)),
    }))
}

/// The dry run: connects read-only to both sides, compiles the plan; writes nothing anywhere.
async fn plan_cmd(State(s): State<Shared>, a: Auth, Path(id): Path<i64>, Body(d): Body<Draft>) -> ApiResult<Json<J>> {
    a.require(Role::Operator)?;
    let l = load(&s, id, d.body)?;
    let spec = specs::build(&s.vault, &s.settings.data_dir, &l.body, &l.src, &l.dst)?;
    let p = blocking(move || {
        let (sd, dd) = discover_both(&spec)?;
        let p = plan::compile(&spec, &sd, &dd).map_err(ApiError::core)?;
        Ok(json!({ "plan": weftcheck_core::json::plan(&p), "description": p.describe(), "writes": false }))
    })
    .await?;
    audit(
        &s.db(),
        Audit {
            actor: Some(&a.username),
            action: "migration_plan",
            target: Some(format!("migration {}", l.name)),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: None,
        },
    );
    Ok(Json(p))
}

/// Both schemas through read-only source sessions (a dry run must not even create a ledger).
fn discover_both(
    spec: &weftcheck_core::spec::Spec,
) -> ApiResult<(weftcheck_core::model::Dataset, weftcheck_core::model::Dataset)> {
    let sd = weftcheck_connectors::probe(&spec.source, weftcheck_connectors::Role::Source).map_err(ApiError::core)?;
    let dd =
        weftcheck_connectors::probe(&spec.destination, weftcheck_connectors::Role::Source).map_err(ApiError::core)?;
    Ok((sd, dd))
}

#[derive(Deserialize, Default)]
struct PreviewReq {
    body: Option<String>,
    /// Destination table of the target to preview; default the first in execution order.
    target: Option<String>,
    limit: Option<usize>,
}

/// Values in columns whose names suggest secrets or personal identifiers are never shown in previews.
fn sensitive(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "pass",
        "secret",
        "token",
        "ssn",
        "social_security",
        "card",
        "cvv",
        "iban",
        "api_key",
        "apikey",
        "private",
        "salt",
        "hash",
    ]
    .iter()
    .any(|p| n.contains(p))
}

/// The first rows of a target, transformed by the core exactly as a run would; nothing is stored or logged.
async fn preview(
    State(s): State<Shared>,
    a: Auth,
    Path(id): Path<i64>,
    Body(r): Body<PreviewReq>,
) -> ApiResult<Json<J>> {
    a.require(Role::Operator)?;
    if !s.allow("preview", &a.username, 30, 60) {
        return Err(ApiError::rate_limited());
    }
    let l = load(&s, id, r.body)?;
    let spec = specs::build(&s.vault, &s.settings.data_dir, &l.body, &l.src, &l.dst)?;
    let limit = r.limit.unwrap_or(10).clamp(1, 20);
    let out = blocking(move || {
        let (sd, dd) = discover_both(&spec)?;
        let p = plan::compile(&spec, &sd, &dd).map_err(ApiError::core)?;
        let ti = match &r.target {
            Some(t) => p.targets.iter().position(|x| &x.name == t).ok_or_else(|| ApiError::bad_request(format!("no target {t:?}")))?,
            None => p.order[0],
        };
        let t = &p.targets[ti];
        let mut src = weftcheck_connectors::open_source(&spec.source).map_err(ApiError::core)?;
        let rows = src.page(t, None, limit).map_err(ApiError::core)?;
        let refs = PlanRefs { plan: &p };
        let cell = |name: &str, v: &weftcheck_core::model::Value| -> J {
            if sensitive(name) {
                json!({ "masked": true })
            } else {
                match v.to_text() {
                    None => J::Null,
                    Some(t) if t.chars().count() > 200 => json!({ "text": t.chars().take(200).collect::<String>(), "truncated": true }),
                    Some(t) => json!({ "text": t }),
                }
            }
        };
        let read: Vec<usize> = t.reads.to_vec();
        let items: Vec<J> = rows
            .iter()
            .map(|row| {
                let source: serde_json::Map<String, J> = read.iter().map(|&i| {
                    let c = &t.source.columns[i];
                    (c.name.clone(), cell(&c.name, &row[i]))
                }).collect();
                let result = match t.transform(row, &refs, p.dest_engine) {
                    Ok(Outcome::Row(vals)) => json!({ "outcome": "row", "values": t.columns.iter().zip(&vals).map(|(c, v)| (c.name.clone(), cell(&c.name, v))).collect::<serde_json::Map<_, _>>() }),
                    Ok(Outcome::Filtered) => json!({ "outcome": "filtered" }),
                    Err(e) => json!({ "outcome": "row_error", "reason": e.message }),
                };
                json!({ "source": source, "result": result })
            })
            .collect();
        Ok(json!({
            "target": t.name, "targets": p.order.iter().map(|&i| p.targets[i].name.clone()).collect::<Vec<_>>(),
            "source_columns": read.iter().map(|&i| t.source.columns[i].name.clone()).collect::<Vec<_>>(),
            "destination_columns": t.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
            "rows": items, "masking": "values of columns named like password, secret, token, card, ssn, iban, key, hash are hidden",
        }))
    })
    .await?;
    audit(
        &s.db(),
        Audit {
            actor: Some(&a.username),
            action: "migration_preview",
            target: Some(format!("migration {}", l.name)),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: Some(format!("{limit} rows, not stored")),
        },
    );
    Ok(Json(out))
}

/// The mapping as a template: the body only. Connection details and credentials are never exported.
async fn export(State(s): State<Shared>, _a: Auth, Path(id): Path<i64>) -> ApiResult<Response> {
    let m = get_json(&s.db(), id)?;
    let name = m["name"].as_str().unwrap_or("migration");
    let file: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let text = format!(
        "# Weftcheck mapping template exported from migration {name:?}.\n# Source engine: {}; destination engine: {}.\n# Connections and credentials are not included: add [source] and [destination] for the CLI,\n# or create a migration in the dashboard and paste this body.\n\n{}",
        m["source"]["engine"].as_str().unwrap_or(""),
        m["destination"]["engine"].as_str().unwrap_or(""),
        m["body"].as_str().unwrap_or("")
    );
    Ok((
        [
            (header::CONTENT_TYPE, "application/toml; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{file}.weftcheck.toml\""),
            ),
        ],
        text,
    )
        .into_response())
}

/// Runs recorded in the destination's ledger (read through a read-only session: listing writes nothing).
async fn history(State(s): State<Shared>, a: Auth, Path(id): Path<i64>) -> ApiResult<Json<J>> {
    a.require(Role::Viewer)?;
    let l = load(&s, id, None)?;
    let spec = specs::build(&s.vault, &s.settings.data_dir, &l.body, &l.src, &l.dst)?;
    let runs = blocking(move || {
        let mut d = weftcheck_connectors::open_destination(&spec.destination).map_err(ApiError::core)?;
        weftcheck_core::json::history(&spec, d.as_mut()).map_err(ApiError::core)
    })
    .await?;
    Ok(Json(json!({ "runs": runs })))
}

async fn abandon(
    State(s): State<Shared>,
    a: Auth,
    Path((id, run_id)): Path<(i64, String)>,
    Body(r): Body<Confirm>,
) -> ApiResult<Json<J>> {
    a.require(Role::Operator)?;
    confirmed(&r.confirm, &run_id)?;
    let l = load(&s, id, None)?;
    let active: i64 = s.db().query_row(
        "SELECT count(*) FROM jobs WHERE migration_id = ?1 AND status IN ('queued','running')",
        [id],
        |r| r.get(0),
    )?;
    if active > 0 {
        return Err(ApiError::conflict("a job of this migration is active"));
    }
    let spec = specs::build(&s.vault, &s.settings.data_dir, &l.body, &l.src, &l.dst)?;
    let by = format!("by {} via the dashboard", a.username);
    let rid = run_id.clone();
    blocking(move || {
        let mut d = weftcheck_connectors::open_destination(&spec.destination).map_err(ApiError::core)?;
        weftcheck_core::run::abandon(d.as_mut(), &rid, &by).map_err(ApiError::core)
    })
    .await?;
    audit(
        &s.db(),
        Audit {
            actor: Some(&a.username),
            action: "run_abandon",
            target: Some(format!("migration {} run {run_id}", l.name)),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: Some("rows already written remain".into()),
        },
    );
    Ok(Json(json!({ "abandoned": run_id })))
}

#[derive(Deserialize)]
struct JobReq {
    /// "run" (copy, then verify) or "verify".
    kind: String,
    /// For a run: the migration's name, typed by the user (a run writes to the destination).
    confirm: Option<String>,
}

async fn start_job(
    State(s): State<Shared>,
    a: Auth,
    Path(id): Path<i64>,
    Body(r): Body<JobReq>,
) -> ApiResult<(StatusCode, Json<J>)> {
    a.require(Role::Operator)?;
    let name = get_json(&s.db(), id)?["name"].as_str().unwrap_or_default().to_string();
    match r.kind.as_str() {
        "run" => confirmed(&r.confirm, &name)?,
        "verify" => {}
        _ => return Err(ApiError::bad_request("kind must be run or verify")),
    }
    let res = jobs::enqueue(&mut s.db(), id, &r.kind, &a.username, None)?;
    match res {
        Enqueued::Job(job) => {
            audit(
                &s.db(),
                Audit {
                    actor: Some(&a.username),
                    action: "job_start",
                    target: Some(format!("migration {name}")),
                    outcome: "ok",
                    ip: Some(&a.ip),
                    detail: Some(format!("{} job {job}", r.kind)),
                },
            );
            s.queue.wake();
            Ok((StatusCode::ACCEPTED, Json(json!({ "job_id": job, "status": "queued" }))))
        }
        Enqueued::Busy(job) => Err(ApiError::conflict(format!(
            "job {job} of this migration is still active; runs never overlap"
        ))
        .with_details(json!({ "active_job_id": job }))),
    }
}
