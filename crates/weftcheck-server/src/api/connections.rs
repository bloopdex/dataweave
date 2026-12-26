//! Connections: where a database is and how to reach it. Passwords are write-only: sealed on save, never
//! returned (responses say only `has_password`), decrypted only in memory to open a database.

use super::{ApiError, ApiResult, Auth, Body, Q, Role, Shared, blocking, confirmed};
use crate::specs::{self, BuildError, ConnectionFields, StoredConnection};
use crate::store::{self, Audit, audit, iso};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value as J, json};

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/connections", get(list).post(create))
        .route("/connections/{id}", get(one).put(update).delete(remove))
        .route("/connections/{id}/test", post(test))
        .route("/connections/{id}/schema", get(schema))
}

impl From<BuildError> for ApiError {
    fn from(e: BuildError) -> Self {
        match e {
            BuildError::Body(m) => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "spec_invalid", m),
            BuildError::Spec(e) => ApiError::core(e),
            BuildError::Secret(m) => ApiError::internal(m),
        }
    }
}

const COLS: &str = "id, name, engine, url, path, schema_name, ledger_schema, tls, secret IS NOT NULL, created_at, updated_at, \
    (SELECT count(*) FROM migrations m WHERE m.source_id = connections.id OR m.destination_id = connections.id), keyspaces";

fn row_json(r: &rusqlite::Row) -> rusqlite::Result<J> {
    Ok(json!({
        "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "engine": r.get::<_, String>(2)?,
        "url": r.get::<_, Option<String>>(3)?, "path": r.get::<_, Option<String>>(4)?,
        "schema": r.get::<_, Option<String>>(5)?, "ledger_schema": r.get::<_, Option<String>>(6)?,
        "tls": r.get::<_, Option<String>>(7)?, "has_password": r.get::<_, bool>(8)?,
        "created_at": iso(r.get(9)?), "updated_at": iso(r.get(10)?), "used_by_migrations": r.get::<_, i64>(11)?,
        "keyspaces": specs::keyspaces(r.get(12)?)?,
    }))
}

fn get_json(db: &rusqlite::Connection, id: i64) -> ApiResult<J> {
    use rusqlite::OptionalExtension;
    db.query_row(&format!("SELECT {COLS} FROM connections WHERE id = ?1"), [id], row_json)
        .optional()?
        .ok_or_else(|| ApiError::not_found("connection"))
}

async fn list(State(s): State<Shared>, _a: Auth) -> ApiResult<Json<J>> {
    let db = s.db();
    let mut st = db.prepare(&format!("SELECT {COLS} FROM connections ORDER BY name"))?;
    let items = st.query_map([], row_json)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Json(json!({ "items": items })))
}

async fn one(State(s): State<Shared>, _a: Auth, Path(id): Path<i64>) -> ApiResult<Json<J>> {
    Ok(Json(get_json(&s.db(), id)?))
}

#[derive(Deserialize)]
struct Save {
    #[serde(flatten)]
    fields: ConnectionFields,
    /// Set (or replace) the password. Absent or null keeps the stored one.
    #[serde(default)]
    password: Option<String>,
    /// Remove the stored password.
    #[serde(default)]
    clear_password: bool,
}

fn unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation)
}

fn clean(mut f: ConnectionFields) -> ConnectionFields {
    for v in [&mut f.url, &mut f.path, &mut f.schema, &mut f.ledger_schema, &mut f.tls] {
        if v.as_deref().is_some_and(|x| x.trim().is_empty()) {
            *v = None;
        }
    }
    if f.keyspaces.as_ref().is_some_and(|k| k.is_empty()) {
        f.keyspaces = None;
    }
    f
}

async fn create(State(s): State<Shared>, a: Auth, Body(r): Body<Save>) -> ApiResult<(StatusCode, Json<J>)> {
    a.require(Role::Operator)?;
    let f = clean(r.fields);
    f.validate().map_err(ApiError::bad_request)?;
    let mut db = s.db();
    let tx = db.transaction()?;
    let now = store::now();
    let res = tx.execute(
        "INSERT INTO connections (name, engine, url, path, schema_name, ledger_schema, tls, keyspaces, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
        params![f.name, f.engine, f.url, f.path, f.schema, f.ledger_schema, f.tls, specs::keyspaces_text(&f.keyspaces), now],
    );
    if let Err(e) = &res
        && unique_violation(e)
    {
        return Err(ApiError::conflict(format!("a connection named {:?} exists", f.name)));
    }
    res?;
    let id = tx.last_insert_rowid();
    if let Some(pw) = r.password.filter(|p| !p.is_empty()) {
        tx.execute(
            "UPDATE connections SET secret = ?1 WHERE id = ?2",
            params![s.vault.seal(&pw, &specs::secret_aad(id)), id],
        )?;
    }
    tx.commit()?;
    audit(
        &db,
        Audit {
            actor: Some(&a.username),
            action: "connection_create",
            target: Some(format!("connection {}", f.name)),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: Some(format!("engine {}", f.engine)),
        },
    );
    Ok((StatusCode::CREATED, Json(get_json(&db, id)?)))
}

async fn update(State(s): State<Shared>, a: Auth, Path(id): Path<i64>, Body(r): Body<Save>) -> ApiResult<Json<J>> {
    a.require(Role::Operator)?;
    let f = clean(r.fields);
    f.validate().map_err(ApiError::bad_request)?;
    let mut db = s.db();
    let tx = db.transaction()?;
    get_json(&tx, id)?;
    let res = tx.execute(
        "UPDATE connections SET name = ?1, engine = ?2, url = ?3, path = ?4, schema_name = ?5, ledger_schema = ?6, tls = ?7, keyspaces = ?8, updated_at = ?9 WHERE id = ?10",
        params![f.name, f.engine, f.url, f.path, f.schema, f.ledger_schema, f.tls, specs::keyspaces_text(&f.keyspaces), store::now(), id],
    );
    if let Err(e) = &res
        && unique_violation(e)
    {
        return Err(ApiError::conflict(format!("a connection named {:?} exists", f.name)));
    }
    res?;
    let mut secret_change = "password unchanged";
    if r.clear_password {
        tx.execute("UPDATE connections SET secret = NULL WHERE id = ?1", [id])?;
        secret_change = "password removed";
    } else if let Some(pw) = r.password.filter(|p| !p.is_empty()) {
        tx.execute(
            "UPDATE connections SET secret = ?1 WHERE id = ?2",
            params![s.vault.seal(&pw, &specs::secret_aad(id)), id],
        )?;
        secret_change = "password replaced";
    }
    tx.commit()?;
    audit(
        &db,
        Audit {
            actor: Some(&a.username),
            action: "connection_update",
            target: Some(format!("connection {}", f.name)),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: Some(secret_change.into()),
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
    let c = get_json(&db, id)?;
    let name = c["name"].as_str().unwrap_or_default().to_string();
    confirmed(&r.confirm, &name)?;
    if c["used_by_migrations"].as_i64() != Some(0) {
        return Err(ApiError::conflict(
            "migrations use this connection; delete or change them first",
        ));
    }
    db.execute("DELETE FROM connections WHERE id = ?1", [id])?;
    audit(
        &db,
        Audit {
            actor: Some(&a.username),
            action: "connection_delete",
            target: Some(format!("connection {name}")),
            outcome: "ok",
            ip: Some(&a.ip),
            detail: Some("stored password destroyed; no database was changed".into()),
        },
    );
    Ok(StatusCode::NO_CONTENT)
}

fn load(s: &Shared, id: i64) -> ApiResult<StoredConnection> {
    specs::load_connection(&s.db(), id)?.ok_or_else(|| ApiError::not_found("connection"))
}

#[derive(Deserialize)]
struct TestReq {
    /// "source" (read-only session) or "destination".
    role: String,
}

/// Connects with the role's session settings and reads the schema; reports table count and server engine.
async fn test(State(s): State<Shared>, a: Auth, Path(id): Path<i64>, Body(r): Body<TestReq>) -> ApiResult<Json<J>> {
    a.require(Role::Operator)?;
    let c = load(&s, id)?;
    let role = match (r.role.as_str(), c.fields.engine.as_str()) {
        // A SQLite destination file is opened read-only for the test: testing must not create a file.
        (_, "sqlite") | ("source", _) => weftcheck_connectors::Role::Source,
        ("destination", _) => weftcheck_connectors::Role::Destination,
        _ => return Err(ApiError::bad_request("role must be source or destination")),
    };
    let ep = specs::endpoint(&s.vault, &s.settings.data_dir, &c)?;
    let started = std::time::Instant::now();
    let res = blocking(move || weftcheck_connectors::probe(&ep, role).map_err(ApiError::core)).await;
    let ms = started.elapsed().as_millis() as u64;
    let (outcome, body) = match &res {
        Ok(d) => ("ok", json!({ "ok": true, "tables": d.tables.len(), "elapsed_ms": ms })),
        Err(e) => (
            "failed",
            json!({ "ok": false, "error": { "code": e.code, "message": e.message }, "elapsed_ms": ms }),
        ),
    };
    audit(
        &s.db(),
        Audit {
            actor: Some(&a.username),
            action: "connection_test",
            target: Some(format!("connection {}", c.fields.name)),
            outcome,
            ip: Some(&a.ip),
            detail: Some(format!("as {}", r.role)),
        },
    );
    Ok(Json(body))
}

#[derive(Deserialize, Default)]
struct SchemaQ {
    /// Case-insensitive part of a table name.
    q: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

/// The schema as Weftcheck models it, read through a read-only session: metadata only, never values. Tables are
/// filtered by `q` and returned a page at a time (`limit` 1–200, default 50), with `total` and `matched` counts.
async fn schema(State(s): State<Shared>, a: Auth, Path(id): Path<i64>, Q(p): Q<SchemaQ>) -> ApiResult<Json<J>> {
    a.require(Role::Operator)?;
    let c = load(&s, id)?;
    let ep = specs::endpoint(&s.vault, &s.settings.data_dir, &c)?;
    // shortcut: discovery reads the whole catalog for every page; cache it if schemas of many thousands of tables
    // make paging slow.
    let mut d =
        blocking(move || weftcheck_connectors::probe(&ep, weftcheck_connectors::Role::Source).map_err(ApiError::core))
            .await?;
    let total = d.tables.len();
    let q = p.q.unwrap_or_default().to_lowercase();
    let (offset, limit) = (p.offset.unwrap_or(0), p.limit.unwrap_or(50).clamp(1, 200));
    let matched: Vec<String> = d
        .tables
        .keys()
        .filter(|n| n.to_lowercase().contains(&q))
        .cloned()
        .collect();
    let page: std::collections::BTreeSet<&String> = matched.iter().skip(offset).take(limit).collect();
    d.tables.retain(|n, _| page.contains(n));
    let mut out = weftcheck_core::json::dataset(&d);
    out["engine"] = json!(d.engine.to_string());
    out["total"] = json!(total);
    out["matched"] = json!(matched.len());
    out["offset"] = json!(offset);
    out["limit"] = json!(limit);
    Ok(Json(out))
}
