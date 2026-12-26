//! Health, overview metrics (computed from the state database, nothing else), audit log, effective settings,
//! the connector matrix, and a configuration backup without credentials.

use super::{ApiResult, Auth, Page, Q, Role, Shared, paged};
use crate::store::{self, iso, iso_opt};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rusqlite::params;
use serde_json::{Value as J, json};

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/overview", get(overview))
        .route("/audit", get(audit_log))
        .route("/settings", get(settings))
        .route("/system", get(system))
        .route("/connectors", get(connectors))
        .route("/backup", get(backup))
}

pub async fn healthz() -> Json<J> {
    Json(json!({ "status": "ok" }))
}

/// Ready when the state database answers.
pub async fn readyz(State(s): State<Shared>) -> Response {
    match s
        .db()
        .query_row("SELECT count(*) FROM users", [], |r| r.get::<_, i64>(0))
    {
        Ok(_) => Json(json!({ "status": "ready" })).into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "state database unavailable" })),
        )
            .into_response(),
    }
}

async fn overview(State(s): State<Shared>, _a: Auth) -> ApiResult<Json<J>> {
    let db = s.db();
    let count = |sql: &str| -> rusqlite::Result<i64> { db.query_row(sql, [], |r| r.get(0)) };
    let since = store::now() - 30 * 86_400;
    let mut by_status = serde_json::Map::new();
    {
        let mut st = db.prepare("SELECT status, count(*) FROM jobs WHERE created_at >= ?1 GROUP BY status")?;
        for row in st.query_map([since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (k, v) = row?;
            by_status.insert(k, v.into());
        }
    }
    let rows_written: i64 = db.query_row(
        "SELECT coalesce(sum(rows_written), 0) FROM jobs WHERE created_at >= ?1 AND kind = 'run'",
        [since],
        |r| r.get(0),
    )?;
    let (passed, failed): (i64, i64) = db.query_row(
        "SELECT count(*) FILTER (WHERE json_extract(report, '$.outcome') = 'passed'),
                count(*) FILTER (WHERE report IS NOT NULL AND json_extract(report, '$.outcome') <> 'passed')
         FROM jobs WHERE created_at >= ?1",
        [since],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // Jobs per day over the last 14 days, oldest first, zero-filled: the overview chart.
    let today = store::now().div_euclid(86_400);
    let mut daily: Vec<J> = Vec::new();
    {
        let mut st = db.prepare(
            "SELECT created_at / 86400, count(*) FILTER (WHERE status = 'succeeded'), count(*) FILTER (WHERE status IN ('failed', 'verification_failed', 'interrupted')), count(*)
             FROM jobs WHERE created_at >= ?1 GROUP BY 1",
        )?;
        let rows: std::collections::HashMap<i64, (i64, i64, i64)> = st
            .query_map([(today - 13) * 86_400], |r| {
                Ok((r.get::<_, i64>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for d in today - 13..=today {
            let (ok, bad, all) = rows.get(&d).copied().unwrap_or((0, 0, 0));
            daily.push(json!({ "date": &iso(d * 86_400)[..10], "succeeded": ok, "failed": bad, "total": all }));
        }
    }
    let recent: Vec<J> = {
        let mut st = db.prepare(&format!(
            "SELECT {} FROM jobs ORDER BY id DESC LIMIT 8",
            super::jobs::JOB_COLS
        ))?;
        st.query_map([], super::jobs::job_json)?
            .collect::<rusqlite::Result<_>>()?
    };
    let next: Option<(String, i64, String)> = {
        use rusqlite::OptionalExtension;
        db.query_row(
            "SELECT m.name, s.next_run_at, s.kind FROM schedules s JOIN migrations m ON m.id = s.migration_id WHERE s.enabled = 1 ORDER BY s.next_run_at LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
    };
    Ok(Json(json!({
        "connections": count("SELECT count(*) FROM connections")?,
        "migrations": count("SELECT count(*) FROM migrations")?,
        "schedules_enabled": count("SELECT count(*) FROM schedules WHERE enabled = 1")?,
        "jobs_active": count("SELECT count(*) FROM jobs WHERE status IN ('queued', 'running')")?,
        "last_30_days": { "jobs_by_status": by_status, "rows_written": rows_written, "verifications_passed": passed, "verifications_not_passed": failed },
        "daily": daily,
        "recent_jobs": recent,
        "next_schedule": next.map(|(m, t, k)| json!({ "migration_name": m, "at": iso(t), "kind": k })),
    })))
}

async fn audit_log(State(s): State<Shared>, a: Auth, Q(p): Q<Page>) -> ApiResult<Json<J>> {
    a.require(Role::Admin)?;
    let db = s.db();
    let lim = p.limit();
    let mut st = db.prepare(
        "SELECT id, at, actor, action, target, outcome, ip, detail FROM audit WHERE id < ?1 ORDER BY id DESC LIMIT ?2",
    )?;
    let items = st
        .query_map(params![p.before(), lim + 1], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                json!({ "id": r.get::<_, i64>(0)?, "at": iso(r.get(1)?), "actor": r.get::<_, Option<String>>(2)?, "action": r.get::<_, String>(3)?,
                        "target": r.get::<_, Option<String>>(4)?, "outcome": r.get::<_, String>(5)?, "ip": r.get::<_, Option<String>>(6)?,
                        "detail": r.get::<_, Option<String>>(7)? }),
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(paged(items, lim))
}

/// The effective remote-access settings. HTTPS is reported only as what this process knows: TLS here, or a proxy
/// declared by the operator (the proxy's own certificate is not verified by this server).
async fn settings(State(s): State<Shared>, a: Auth, headers: axum::http::HeaderMap) -> ApiResult<Json<J>> {
    a.require(Role::Admin)?;
    let st = &s.settings;
    let forwarded_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let https = match s.transport {
        crate::config::Transport::Tls => json!({ "state": "enabled", "by": "this server (TLS certificate loaded)" }),
        crate::config::Transport::Proxy => json!({
            "state": if forwarded_proto.as_deref() == Some("https") { "reported by proxy" } else { "declared, not seen on this request" },
            "by": "reverse proxy (declared with --behind-proxy)", "x_forwarded_proto": forwarded_proto,
        }),
        crate::config::Transport::Loopback => {
            json!({ "state": "disabled", "by": "plain HTTP on a loopback address: reachable only from this machine" })
        }
    };
    Ok(Json(json!({
        "bind": st.bind.to_string(),
        "transport": s.transport.as_str(),
        "https": https,
        "public_url": st.public_url,
        "accepted_hosts": s.hosts,
        "secure_cookies": s.transport.secure_cookies(),
        "data_dir": st.data_dir.display().to_string(),
        "web_dir": st.web_dir.as_ref().map(|p| p.display().to_string()),
        "max_jobs": st.max_jobs,
        "session_idle_minutes": st.session_idle_minutes,
        "session_max_hours": st.session_max_hours,
        "secret_key_source": if std::env::var_os("WEFTCHECK_SECRET_KEY").is_some() { "environment (WEFTCHECK_SECRET_KEY)" } else { "file (data_dir/secret.key)" },
        "how_to_change": "settings are command-line flags or WEFTCHECK_* environment variables; restart the server to apply (docs/server.md)",
    })))
}

async fn system(State(s): State<Shared>, _a: Auth) -> ApiResult<Json<J>> {
    let db = s.db();
    let (queued, running): (i64, i64) = db.query_row(
        "SELECT count(*) FILTER (WHERE status = 'queued'), count(*) FILTER (WHERE status = 'running') FROM jobs",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let last_event: Option<i64> = db.query_row("SELECT max(at) FROM job_events", [], |r| r.get(0))?;
    let size = std::fs::metadata(&s.db_path).map(|m| m.len()).ok();
    Ok(Json(json!({
        "version": weftcheck_core::VERSION,
        "uptime_s": s.started.elapsed().as_secs(),
        "jobs": { "queued": queued, "running": running, "worker_slots": s.settings.max_jobs, "slots_busy": s.queue.running(s.settings.max_jobs as usize) },
        "last_job_event_at": iso_opt(last_event),
        "state_db_bytes": size,
    })))
}

/// The tested compatibility matrix (public: it is the same as `weftcheck connectors --json`).
async fn connectors() -> Json<J> {
    use weftcheck_core::compat;
    Json(json!({
        "format": "weftcheck.connectors/v1",
        "sources": compat::sources().iter().map(|e| e.to_string()).collect::<Vec<_>>(),
        "destinations": compat::destinations().iter().map(|e| e.to_string()).collect::<Vec<_>>(),
        "paths": compat::MATRIX.iter().map(|p| json!({ "source": p.source.to_string(), "destination": p.destination.to_string(), "evidence": p.evidence })).collect::<Vec<_>>(),
    }))
}

/// Connections (without passwords), migrations and schedules as one JSON document.
async fn backup(State(s): State<Shared>, a: Auth) -> ApiResult<Response> {
    a.require(Role::Admin)?;
    let db = s.db();
    let q = |sql: &str, f: fn(&rusqlite::Row) -> rusqlite::Result<J>| -> rusqlite::Result<Vec<J>> {
        let mut st = db.prepare(sql)?;
        st.query_map([], f)?.collect()
    };
    let connections = q(
        "SELECT name, engine, url, path, schema_name, ledger_schema, tls, secret IS NOT NULL FROM connections ORDER BY name",
        |r| {
            Ok(
                json!({ "name": r.get::<_, String>(0)?, "engine": r.get::<_, String>(1)?, "url": r.get::<_, Option<String>>(2)?, "path": r.get::<_, Option<String>>(3)?,
                   "schema": r.get::<_, Option<String>>(4)?, "ledger_schema": r.get::<_, Option<String>>(5)?, "tls": r.get::<_, Option<String>>(6)?,
                   "had_password": r.get::<_, bool>(7)? }),
            )
        },
    )?;
    let migrations = q(
        "SELECT m.name, sc.name, dc.name, m.body FROM migrations m JOIN connections sc ON sc.id = m.source_id JOIN connections dc ON dc.id = m.destination_id ORDER BY m.name",
        |r| {
            Ok(
                json!({ "name": r.get::<_, String>(0)?, "source": r.get::<_, String>(1)?, "destination": r.get::<_, String>(2)?, "body": r.get::<_, String>(3)? }),
            )
        },
    )?;
    let schedules = q(
        "SELECT m.name, s.kind, s.interval_minutes, s.enabled FROM schedules s JOIN migrations m ON m.id = s.migration_id ORDER BY m.name",
        |r| {
            Ok(
                json!({ "migration": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "interval_minutes": r.get::<_, i64>(2)?, "enabled": r.get::<_, bool>(3)? }),
            )
        },
    )?;
    store::audit(
        &db,
        store::Audit {
            actor: Some(&a.username),
            action: "backup_export",
            target: None,
            outcome: "ok",
            ip: Some(&a.ip),
            detail: Some("credentials excluded".into()),
        },
    );
    let doc = json!({
        "format": "weftcheck.backup/v1", "created_at": iso(store::now()), "tool_version": weftcheck_core::VERSION,
        "credentials": "excluded: re-enter connection passwords after restoring",
        "connections": connections, "migrations": migrations, "schedules": schedules,
    });
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"weftcheck-backup.json\"".to_string(),
            ),
        ],
        format!("{doc:#}\n"),
    )
        .into_response())
}
