//! The `weftcheck` command-line tool. Exit codes (docs/product.md): 0 success, 1 verification failed,
//! 2 nothing done (invalid input or precondition), 3 failed part-way (resumable).

mod log;

use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{Value as Json, json};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use weftcheck_core::adapter::{self, Destination, EventRecord, RunStatus, Source};
use weftcheck_core::model::{Dataset, Engine};
use weftcheck_core::plan::{self, Plan};
use weftcheck_core::spec::{self, Spec};
use weftcheck_core::verify::{self, Status, Verification};
use weftcheck_core::{Diagnostic, Error, Severity, run};

#[derive(Parser)]
#[command(
    name = "weftcheck",
    version,
    about = "Verifiable data migrations: move data under a typed mapping, then prove the destination equals the mapping applied to the source."
)]
struct Cli {
    /// Event output on stderr.
    #[arg(long, global = true, value_parser = ["human", "json"], default_value = "human")]
    log: String,
    /// No event output on stderr.
    #[arg(long, global = true)]
    quiet: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum Side {
    Source,
    Destination,
}

#[derive(Subcommand)]
enum Command {
    /// Parse and type-check a specification against both live schemas.
    Check {
        /// The specification file (TOML).
        spec: PathBuf,
    },
    /// Show what a run would do: targets in order, conversions, checks, relationships.
    Plan {
        /// The specification file (TOML).
        spec: PathBuf,
        /// Print the plan as JSON (format weftcheck.plan/v1).
        #[arg(long)]
        json: bool,
    },
    /// Show one side's schema as Weftcheck models it.
    Discover {
        /// The specification file (TOML).
        spec: PathBuf,
        /// Which database to describe.
        #[arg(long, value_enum)]
        side: Side,
        /// Print the schema as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Copy (or resume copying), then verify.
    Run {
        /// The specification file (TOML).
        spec: PathBuf,
        /// Copy only; verify later with `weftcheck verify`.
        #[arg(long)]
        no_verify: bool,
        /// Write the verification report (JSON) to this file.
        #[arg(long)]
        report: Option<PathBuf>,
        /// Print the run summary (with --no-verify) or the verification report as JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Verify that the destination equals the specification applied to the source.
    Verify {
        /// The specification file (TOML).
        spec: PathBuf,
        /// A run id from `weftcheck history`; default: the latest run of this specification.
        #[arg(long)]
        run: Option<String>,
        /// Write the verification report (JSON) to this file.
        #[arg(long)]
        report: Option<PathBuf>,
        /// Print the verification report as JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// List runs recorded in the destination's ledger.
    History {
        /// The specification file (TOML).
        spec: PathBuf,
        /// Print the runs as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the supported engines and the tested source → destination paths.
    Connectors {
        /// Print the matrix as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Give up an incomplete run so a new one can start (data already written stays; nothing is deleted).
    Abandon {
        /// The specification file (TOML).
        spec: PathBuf,
        /// The incomplete run to abandon, from `weftcheck history`.
        #[arg(long)]
        run: String,
    },
}

type Result<T> = std::result::Result<T, Error>;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let format = if cli.quiet {
        log::LogFormat::Quiet
    } else if cli.log == "json" {
        log::LogFormat::Json
    } else {
        log::LogFormat::Human
    };
    let mut sink = log::StderrSink { format };
    if let Command::Connectors { json } = cli.command {
        connectors(json);
        return ExitCode::SUCCESS;
    }
    let path = match &cli.command {
        Command::Check { spec }
        | Command::Plan { spec, .. }
        | Command::Discover { spec, .. }
        | Command::Run { spec, .. }
        | Command::Verify { spec, .. }
        | Command::History { spec, .. }
        | Command::Abandon { spec, .. } => spec.clone(),
        Command::Connectors { .. } => unreachable!("handled above"),
    };
    let result = spec::load(&path).and_then(|spec| match cli.command {
        Command::Check { .. } => check(&path, &spec),
        Command::Plan { json, .. } => plan_cmd(&path, &spec, json),
        Command::Discover { side, json, .. } => discover(&spec, side, json),
        Command::Run {
            no_verify,
            report,
            json,
            ..
        } => run_cmd(&path, &spec, no_verify, report.as_deref(), json, &mut sink),
        Command::Verify { run, report, json, .. } => {
            verify_cmd(&path, &spec, run.as_deref(), report.as_deref(), json, &mut sink)
        }
        Command::History { json, .. } => history(&spec, json),
        Command::Abandon { run, .. } => abandon(&spec, &run),
        Command::Connectors { .. } => unreachable!("handled above"),
    });
    match result {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            report_error(&path, &e);
            ExitCode::from(e.kind.exit_code() as u8)
        }
    }
}

fn open_source(spec: &Spec) -> Result<Box<dyn Source>> {
    Ok(weftcheck_connectors::open_source(&spec.source)?)
}

fn open_destination(spec: &Spec) -> Result<Box<dyn Destination>> {
    Ok(weftcheck_connectors::open_destination(&spec.destination)?)
}

struct Session {
    src: Box<dyn Source>,
    dst: Box<dyn Destination>,
    plan: Plan,
}

fn compile(path: &Path, spec: &Spec) -> Result<Session> {
    let mut src = open_source(spec)?;
    let mut dst = open_destination(spec)?;
    let (s, d) = (src.discover()?, dst.discover()?);
    let plan = plan::compile(spec, &s, &d)?;
    print_diagnostics(path, &plan.warnings);
    Ok(Session { src, dst, plan })
}

fn check(path: &Path, spec: &Spec) -> Result<u8> {
    let s = compile(path, spec)?;
    println!(
        "{}: valid — {} target(s), plan {}",
        path.display(),
        s.plan.targets.len(),
        &s.plan.hash[..12]
    );
    Ok(0)
}

fn plan_cmd(path: &Path, spec: &Spec, as_json: bool) -> Result<u8> {
    let s = compile(path, spec)?;
    if as_json {
        println!("{:#}", plan_json(&s.plan));
    } else {
        print!("{}", s.plan.describe());
        println!("\nplan hash {}", s.plan.hash);
    }
    Ok(0)
}

fn plan_json(p: &Plan) -> Json {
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

fn discover(spec: &Spec, side: Side, as_json: bool) -> Result<u8> {
    let d: Dataset = match side {
        Side::Source => open_source(spec)?.discover()?,
        Side::Destination => open_destination(spec)?.discover()?,
    };
    if as_json {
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
        println!("{:#}", json!({ "namespace": d.namespace, "tables": tables }));
        return Ok(0);
    }
    for t in d.tables.values() {
        println!(
            "table {} (primary key: {})",
            t.name,
            if t.primary_key.is_empty() {
                "none".into()
            } else {
                t.primary_key.join(", ")
            }
        );
        for c in &t.columns {
            let null = if c.nullable { "" } else { " NOT NULL" };
            println!("  {:<24} {:<28} {}{null}", c.name, c.native, c.ty);
        }
        for f in &t.foreign_keys {
            println!(
                "  fk {}: ({}) -> {}({})",
                f.name,
                f.columns.join(", "),
                f.parent_table,
                f.parent_columns.join(", ")
            );
        }
    }
    Ok(0)
}

fn run_cmd(
    path: &Path,
    spec: &Spec,
    no_verify: bool,
    report: Option<&Path>,
    as_json: bool,
    sink: &mut log::StderrSink,
) -> Result<u8> {
    let mut s = compile(path, spec)?;
    let r = run::run(spec, &s.plan, s.src.as_mut(), s.dst.as_mut(), sink)?;
    if !as_json || no_verify {
        let verb = if r.resumed {
            "resumed and completed"
        } else {
            "completed"
        };
        if as_json {
            let targets: Vec<Json> = r
                .targets
                .iter()
                .map(|t| json!({"name": t.name, "read": t.read, "written": t.written, "filtered": t.filtered, "rejected": t.rejected, "batches": t.batches}))
                .collect();
            println!(
                "{:#}",
                json!({"run_id": r.run_id, "resumed": r.resumed, "targets": targets, "copy_duration_ms": r.duration_ms as u64})
            );
        } else {
            println!("run {} {verb} in {} ms", r.run_id, r.duration_ms);
            for t in &r.targets {
                println!(
                    "  {:<24} read {:>9}  written {:>9}  filtered {:>7}  rejected {:>5}",
                    t.name, t.read, t.written, t.filtered, t.rejected
                );
            }
        }
    }
    if no_verify {
        return Ok(0);
    }
    let v = verify::verify(spec, &s.plan, Some(&r.run_id), s.src.as_mut(), s.dst.as_mut(), sink)?;
    finish_verification(&v, report, as_json)
}

fn verify_cmd(
    path: &Path,
    spec: &Spec,
    run_id: Option<&str>,
    report: Option<&Path>,
    as_json: bool,
    sink: &mut log::StderrSink,
) -> Result<u8> {
    let mut s = compile(path, spec)?;
    let v = verify::verify(spec, &s.plan, run_id, s.src.as_mut(), s.dst.as_mut(), sink)?;
    finish_verification(&v, report, as_json)
}

fn finish_verification(v: &Verification, report: Option<&Path>, as_json: bool) -> Result<u8> {
    if let Some(p) = report {
        std::fs::write(p, format!("{:#}\n", v.report))
            .map_err(|e| Error::internal(format!("cannot write report {}: {e}", p.display())))?;
    }
    if as_json {
        println!("{:#}", v.report);
    } else {
        print_verification(&v.report);
    }
    Ok(if v.status == Status::Passed { 0 } else { 1 })
}

fn print_verification(r: &Json) {
    let s = |v: &Json| v.as_str().unwrap_or("").to_string();
    for t in r["targets"].as_array().into_iter().flatten() {
        println!(
            "{:<15} {:<24} {} (expected {}, found {})",
            s(&t["status"]),
            s(&t["name"]),
            s(&t["reason"]),
            t["expected_rows"],
            t["actual_rows"]
        );
        for kind in ["missing", "extra", "duplicate", "changed"] {
            for d in t["discrepancies"][kind].as_array().into_iter().flatten().take(10) {
                let cols = d.get("columns").map(|c| format!(" columns {c}")).unwrap_or_default();
                println!("                {kind}: key {}{cols}", d["key"]);
            }
        }
        if t["discrepancies_truncated"] == true {
            println!("                (lists truncated; see the JSON report)");
        }
        for u in t["uncomputable_rows"].as_array().into_iter().flatten().take(10) {
            println!(
                "                cannot compute row for source key {}: {}",
                u["source_key"],
                s(&u["reason"])
            );
        }
    }
    for rel in r["relationships"].as_array().into_iter().flatten() {
        println!(
            "{:<15} relationship {} ({} dangling references)",
            s(&rel["status"]),
            s(&rel["name"]),
            rel["dangling"]
        );
    }
    for inv in r["invariants"].as_array().into_iter().flatten() {
        println!(
            "{:<15} invariant {:?}: expected {}, found {}",
            s(&inv["status"]),
            s(&inv["name"]),
            inv["expected"],
            inv["actual"]
        );
    }
    println!("verification {}: {}", s(&r["outcome"]), s(&r["method"]));
}

fn history(spec: &Spec, as_json: bool) -> Result<u8> {
    let mut dst = open_destination(spec)?;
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
    if as_json {
        println!("{:#}", json!({ "runs": out }));
    } else if out.is_empty() {
        println!("no runs recorded in the destination ledger");
    } else {
        for r in &out {
            let v = r["last_verification"]
                .as_str()
                .map(|v| format!(", last verification: {v}"))
                .unwrap_or_default();
            let other = if r["same_spec"] == true {
                ""
            } else {
                " (different specification)"
            };
            println!(
                "run {} {} {}{v}{other}",
                r["run_id"].as_str().unwrap_or(""),
                r["created_at"].as_str().unwrap_or(""),
                r["status"].as_str().unwrap_or("")
            );
            for t in r["targets"].as_array().into_iter().flatten() {
                println!(
                    "  {:<24} {} batches, {} rows written, {} rejected",
                    t["name"].as_str().unwrap_or(""),
                    t["batches"],
                    t["written"],
                    t["rejected"]
                );
            }
        }
    }
    Ok(0)
}

fn abandon(spec: &Spec, run_id: &str) -> Result<u8> {
    let mut dst = open_destination(spec)?;
    dst.lock()?;
    if !dst.runs()?.iter().any(|r| r.run_id == run_id) {
        return Err(Error::precondition(format!("no run {run_id:?} in the ledger")));
    }
    if adapter::status(&dst.events(run_id)?) != RunStatus::Incomplete {
        return Err(Error::precondition(format!(
            "run {run_id} is not incomplete; only an incomplete run can be abandoned"
        )));
    }
    dst.append_event(&EventRecord::new(run_id, "abandoned", None, "by weftcheck abandon"))?;
    println!("run {run_id} abandoned; rows it wrote remain in the destination (Weftcheck never deletes)");
    Ok(0)
}

fn connectors(as_json: bool) {
    use weftcheck_core::compat;
    if as_json {
        let paths: Vec<Json> = compat::MATRIX
            .iter()
            .map(|p| {
                json!({"source": p.source.to_string(), "destination": p.destination.to_string(), "evidence": p.evidence})
            })
            .collect();
        let names = |v: Vec<Engine>| v.iter().map(|e| e.to_string()).collect::<Vec<_>>();
        println!(
            "{:#}",
            json!({
                "format": "weftcheck.connectors/v1",
                "sources": names(compat::sources()),
                "destinations": names(compat::destinations()),
                "paths": paths,
            })
        );
        return;
    }
    let w = 10;
    print!("{:<w$}", "from \\ to");
    for d in Engine::ALL {
        print!("{:<w$}", d.to_string());
    }
    println!();
    for s in Engine::ALL {
        print!("{:<w$}", s.to_string());
        for d in Engine::ALL {
            print!("{:<w$}", if compat::path(s, d).is_some() { "tested" } else { "-" });
        }
        println!();
    }
    println!(
        "\n\"tested\": an end-to-end migrate-and-verify test runs against real servers; other pairs are refused (E003)"
    );
}

fn print_diagnostics(path: &Path, diags: &[Diagnostic]) {
    for d in diags {
        if d.location.is_some() {
            eprintln!("{}:{d}", path.display());
        } else {
            eprintln!("{d}");
        }
    }
}

fn report_error(path: &Path, e: &Error) {
    print_diagnostics(path, &e.diagnostics);
    let errors = e.diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
    if e.diagnostics.is_empty() || errors > 0 {
        eprintln!("error: {}", e.message);
    }
    if let Some(h) = &e.hint {
        eprintln!("  hint: {h}");
    }
}
