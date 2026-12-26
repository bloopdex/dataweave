//! JSON views shared by every interface (CLI, server API): one definition of each document format, so the
//! dashboard and `--json` never disagree. None of these carry row values or secrets.

use crate::Result;
use crate::adapter::{self, Destination, RunStatus};
use crate::model::Dataset;
use crate::plan::Plan;
use crate::spec::Spec;
use serde_json::{Value as Json, json};

/// Format `weftcheck.plan/v1`.
pub fn plan(p: &Plan) -> Json {
    let targets: Vec<Json> = p
        .order
        .iter()
        .map(|&i| {
            let t = &p.targets[i];
            json!({
                "name": t.name,
                "source": t.source.name,
                "source_key": t.source_key_names(),
                "destination_key": t.dest_key_names(),
                "filtered": t.filter.is_some(),
                "columns": t.columns.iter().map(|c| json!({
                    "name": c.name, "expression": c.text, "expression_type": c.ty.ty.to_string(), "nullable": c.ty.nullable,
                    "column_type": c.column.ty.to_string(), "native": c.column.native, "conversion": c.coerce.describe(),
                })).collect::<Vec<_>>(),
                "unassigned": t.unassigned.iter().map(|(n, why)| json!({"name": n, "reason": why})).collect::<Vec<_>>(),
                "overriding_system_value": t.overriding_system_value,
                "key_mapping": match &t.key_mapping {
                    crate::plan::KeyMapping::OneToOne => json!({"one_to_one": true}),
                    crate::plan::KeyMapping::Unproven(why) => json!({"one_to_one": false, "reason": why}),
                },
            })
        })
        .collect();
    json!({
        "format": "weftcheck.plan/v1",
        "hash": p.hash,
        "spec_hash": p.spec_hash,
        "targets": targets,
        "relationships": p.relationships.iter().map(|r| json!({
            "name": r.name, "child": p.targets[r.child].name, "child_columns": r.child_columns,
            "parent": p.targets[r.parent].name, "parent_columns": r.parent_columns,
        })).collect::<Vec<_>>(),
        "warnings": p.warnings.iter().map(|w| json!({"code": w.code, "message": w.message})).collect::<Vec<_>>(),
    })
}

/// A discovered schema.
pub fn dataset(d: &Dataset) -> Json {
    let tables: Vec<Json> = d
        .tables
        .values()
        .map(|t| {
            json!({
                "name": t.name, "primary_key": t.primary_key, "uniques": t.uniques, "estimated_rows": t.estimated_rows,
                "columns": t.columns.iter().map(|c| json!({
                    "name": c.name, "type": c.ty.to_string(), "native": c.native, "nullable": c.nullable,
                    "default": c.default, "identity": c.identity.is_some(), "generated": c.generated,
                })).collect::<Vec<_>>(),
                "foreign_keys": t.foreign_keys.iter().map(|f| json!({
                    "name": f.name, "columns": f.columns, "parent_table": f.parent_table, "parent_columns": f.parent_columns,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({ "namespace": d.namespace, "tables": tables })
}

/// The runs recorded in the destination's ledger, oldest first (read only).
pub fn history(spec: &Spec, dst: &mut dyn Destination) -> Result<Vec<Json>> {
    let mut out = Vec::new();
    for r in dst.runs()? {
        let events = dst.events(&r.run_id)?;
        let status = match adapter::status(&events) {
            RunStatus::Completed => "completed",
            RunStatus::Incomplete => "incomplete",
            RunStatus::Abandoned => "abandoned",
        };
        let verified = events
            .iter()
            .rev()
            .find(|e| e.event == "verified" || e.event == "verification_failed")
            .map(|e| e.detail.clone());
        let mut targets = Vec::new();
        for t in &spec.targets {
            let b = dst.batches(&r.run_id, &t.table.value)?;
            let rejects = dst.rejected_keys(&r.run_id, &t.table.value)?;
            targets.push(json!({
                "name": t.table.value, "batches": b.len(), "written": b.iter().map(|x| x.written).sum::<i64>(),
                "rejected": rejects.len(), "rejected_keys": rejects.iter().take(20).collect::<Vec<_>>(),
            }));
        }
        out.push(json!({
            "run_id": r.run_id, "created_at": r.created_at, "status": status, "last_verification": verified,
            "same_spec": r.spec_hash == spec.hash, "tool_version": r.tool_version, "targets": targets,
        }));
    }
    Ok(out)
}
