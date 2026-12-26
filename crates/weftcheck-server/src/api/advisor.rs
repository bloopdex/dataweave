//! The compatibility advisor: what a source → destination path keeps and loses (from the engine descriptors and
//! the matrix, nothing computed here), and a check of two saved connections through the real planner.

use super::{ApiError, ApiResult, Auth, Body, Role, Shared, blocking, diagnostics};
use crate::specs;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value as J, json};
use weftcheck_core::compat;
use weftcheck_core::model::Engine;
use weftcheck_core::plan::{self, draft};

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/connectors/{source}/{destination}", get(advice))
        .route("/advisor/check", post(check))
}

fn engine(name: &str) -> ApiResult<Engine> {
    Engine::from_name(name).ok_or_else(|| ApiError::not_found(&format!("engine {name:?}")))
}

/// Public, like GET /connectors: the same document as `weftcheck connectors SOURCE DEST --json`.
async fn advice(Path((source, destination)): Path<(String, String)>) -> ApiResult<Json<J>> {
    Ok(Json(compat::advise(engine(&source)?, engine(&destination)?)))
}

#[derive(Deserialize)]
struct CheckReq {
    source_id: i64,
    destination_id: i64,
}

/// Reads both schemas through read-only sessions, drafts a same-name mapping and compiles it. Writes nothing:
/// the draft is returned for the user to save as a migration.
async fn check(State(s): State<Shared>, a: Auth, Body(r): Body<CheckReq>) -> ApiResult<Json<J>> {
    a.require(Role::Operator)?;
    let (src, dst) = {
        let db = s.db();
        (
            specs::load_connection(&db, r.source_id)?.ok_or_else(|| ApiError::not_found("source connection"))?,
            specs::load_connection(&db, r.destination_id)?
                .ok_or_else(|| ApiError::not_found("destination connection"))?,
        )
    };
    let advice = compat::advise(engine(&src.fields.engine)?, engine(&dst.fields.engine)?);
    if advice["status"] == "refused" {
        return Ok(Json(
            json!({ "advice": advice, "draft": null, "plan": null, "diagnostics": [] }),
        ));
    }
    let (sep, dep) = (
        specs::endpoint(&s.vault, &s.settings.data_dir, &src)?,
        specs::endpoint(&s.vault, &s.settings.data_dir, &dst)?,
    );
    let st = s.clone();
    let out = blocking(move || {
        use weftcheck_connectors::{Role as R, probe};
        let sd = probe(&sep, R::Source).map_err(ApiError::core)?;
        let dd = probe(&dep, R::Source).map_err(ApiError::core)?;
        let d = draft::draft(&sd, &dd);
        let summary = json!({
            "body": d.body,
            "matched": d.matched.iter().map(|(t, f)| json!({"table": t, "from": f})).collect::<Vec<_>>(),
            "unmatched_destination": d.unmatched_destination,
            "unmatched_source": d.unmatched_source,
            "skipped_columns": d.skipped_columns,
        });
        if d.matched.is_empty() {
            return Ok(json!({ "draft": summary, "plan": null, "diagnostics": [],
                "message": "no destination table has a source table of the same name; write the mapping in the Studio" }));
        }
        let spec = specs::build(&st.vault, &st.settings.data_dir, &d.body, &src, &dst)?;
        Ok(match plan::compile(&spec, &sd, &dd) {
            Ok(p) => json!({ "draft": summary, "plan": weftcheck_core::json::plan(&p), "diagnostics": [] }),
            Err(e) => json!({ "draft": summary, "plan": null, "diagnostics": diagnostics(&e.diagnostics), "message": e.message }),
        })
    })
    .await?;
    let mut out = out;
    out["advice"] = advice;
    Ok(Json(out))
}
