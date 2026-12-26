//! Verification report exports. The input is the `weftcheck.verification/v1` document, which names keys and
//! columns but holds no row values; everything is escaped for its format.

use serde_json::Value as J;

fn s(v: &J) -> String {
    match v {
        J::String(x) => x.clone(),
        J::Null => String::new(),
        other => other.to_string(),
    }
}

fn csv_field(x: &str) -> String {
    // Leading = + - @ are prefixed so spreadsheet programs do not evaluate the cell as a formula.
    let x = if x.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{x}")
    } else {
        x.to_string()
    };
    if x.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", x.replace('"', "\"\""))
    } else {
        x
    }
}

/// One line per finding: target summaries, each discrepancy, relationships and invariants.
pub fn csv(r: &J) -> String {
    let mut out = String::from("section,name,status,kind,key,columns,expected,actual,detail\n");
    let mut line = |f: [String; 9]| {
        out.push_str(&f.iter().map(|x| csv_field(x)).collect::<Vec<_>>().join(","));
        out.push('\n');
    };
    for t in r["targets"].as_array().into_iter().flatten() {
        line([
            "target".into(),
            s(&t["name"]),
            s(&t["status"]),
            String::new(),
            String::new(),
            String::new(),
            s(&t["expected_rows"]),
            s(&t["actual_rows"]),
            s(&t["reason"]),
        ]);
        for kind in ["missing", "extra", "duplicate", "changed"] {
            for d in t["discrepancies"][kind].as_array().into_iter().flatten() {
                line([
                    "discrepancy".into(),
                    s(&t["name"]),
                    String::new(),
                    kind.into(),
                    s(&d["key"]),
                    s(&d["columns"]),
                    String::new(),
                    String::new(),
                    d.get("copies").map(s).unwrap_or_default(),
                ]);
            }
        }
        for u in t["uncomputable_rows"].as_array().into_iter().flatten() {
            line([
                "uncomputable".into(),
                s(&t["name"]),
                String::new(),
                String::new(),
                s(&u["source_key"]),
                String::new(),
                String::new(),
                String::new(),
                s(&u["reason"]),
            ]);
        }
    }
    for rel in r["relationships"].as_array().into_iter().flatten() {
        line([
            "relationship".into(),
            s(&rel["name"]),
            s(&rel["status"]),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            s(&rel["dangling"]),
            "dangling references".into(),
        ]);
    }
    for inv in r["invariants"].as_array().into_iter().flatten() {
        line([
            "invariant".into(),
            s(&inv["name"]),
            s(&inv["status"]),
            String::new(),
            String::new(),
            String::new(),
            s(&inv["expected"]),
            s(&inv["actual"]),
            s(&inv["compared_with"]),
        ]);
    }
    line([
        "verification".into(),
        String::new(),
        s(&r["outcome"]),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        s(&r["method"]),
    ]);
    out
}

pub fn esc(x: &str) -> String {
    x.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// A self-contained page (inline styles only, no scripts) suitable for archiving or attaching to a ticket.
pub fn html(migration: &str, job: i64, r: &J) -> String {
    let outcome = s(&r["outcome"]);
    let mut rows = String::new();
    for t in r["targets"].as_array().into_iter().flatten() {
        rows.push_str(&format!(
            "<tr><td>{}</td><td class=\"{}\">{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            esc(&s(&t["name"])),
            if s(&t["status"]) == "passed" { "ok" } else { "bad" },
            esc(&s(&t["status"])),
            esc(&s(&t["expected_rows"])),
            esc(&s(&t["actual_rows"])),
            esc(&s(&t["reason"]))
        ));
        for kind in ["missing", "extra", "duplicate", "changed"] {
            for d in t["discrepancies"][kind].as_array().into_iter().flatten().take(200) {
                rows.push_str(&format!(
                    "<tr class=\"sub\"><td></td><td>{kind}</td><td colspan=\"4\">key {}{}</td></tr>",
                    esc(&s(&d["key"])),
                    d.get("columns")
                        .map(|c| format!(" — columns {}", esc(&s(c))))
                        .unwrap_or_default()
                ));
            }
        }
    }
    let mut extra = String::new();
    for rel in r["relationships"].as_array().into_iter().flatten() {
        extra.push_str(&format!(
            "<li>relationship {}: {} ({} dangling)</li>",
            esc(&s(&rel["name"])),
            esc(&s(&rel["status"])),
            esc(&s(&rel["dangling"]))
        ));
    }
    for inv in r["invariants"].as_array().into_iter().flatten() {
        extra.push_str(&format!(
            "<li>invariant {}: {} (expected {}, found {})</li>",
            esc(&s(&inv["name"])),
            esc(&s(&inv["status"])),
            esc(&s(&inv["expected"])),
            esc(&s(&inv["actual"]))
        ));
    }
    format!(
        r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Weftcheck verification — {m} — job {job}</title>
<style>body{{font:15px/1.5 system-ui,sans-serif;margin:2rem auto;max-width:60rem;padding:0 1rem;color:#1b1f24}}
table{{border-collapse:collapse;width:100%}}td,th{{border-bottom:1px solid #d5d9de;padding:.35rem .5rem;text-align:left;vertical-align:top}}
.ok{{color:#11663a;font-weight:600}}.bad{{color:#a4161a;font-weight:600}}.sub td{{color:#4a525c;font-size:.9em}}
.badge{{display:inline-block;padding:.15rem .6rem;border-radius:1rem;background:{bg};color:#fff}}code{{font-size:.9em}}</style></head>
<body><h1>Verification report</h1>
<p>Migration <strong>{m}</strong> · job {job} · run <code>{run}</code></p>
<p>Outcome: <span class="badge">{o}</span> · method: {method}</p>
<p>Spec <code>{spec}</code> · plan <code>{plan}</code> · Weftcheck {ver}</p>
<table><thead><tr><th>Target</th><th>Status</th><th>Expected rows</th><th>Found rows</th><th>Reason</th></tr></thead><tbody>{rows}</tbody></table>
<ul>{extra}</ul>
<p><small>This report names keys and columns only; it contains no row values. The full machine-readable report is the JSON export.</small></p>
</body></html>
"#,
        m = esc(migration),
        run = esc(&s(&r["run_id"])),
        o = esc(&outcome),
        bg = if outcome == "passed" { "#11663a" } else { "#a4161a" },
        method = esc(&s(&r["method"])),
        spec = esc(&s(&r["spec_hash"])),
        plan = esc(&s(&r["plan_hash"])),
        ver = esc(&s(&r["tool_version"])),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exports_escape_their_input() {
        let r = json!({
            "outcome": "failed", "method": "full", "run_id": "r1",
            "invariants": [{ "name": "=HYPERLINK(1)", "status": "passed", "expected": 1, "actual": 1, "compared_with": "source" }],
            "targets": [{ "name": "t<script>", "status": "failed", "expected_rows": 2, "actual_rows": 2, "reason": "a,b",
                          "discrepancies": { "missing": [], "extra": [], "duplicate": [], "changed": [{ "key": ["=cmd()"], "columns": ["email"] }] } }],
        });
        let c = csv(&r);
        assert!(c.contains("\"a,b\""), "{c}");
        assert!(
            c.contains(",'=HYPERLINK(1)") && !c.contains(",=HYPERLINK"),
            "formula cells are neutralised: {c}"
        );
        let h = html("<m>", 1, &r);
        assert!(!h.contains("<script>") && h.contains("t&lt;script&gt;") && h.contains("&lt;m&gt;"));
    }
}
