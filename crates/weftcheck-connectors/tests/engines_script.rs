//! ci/engines.sh: its engine table follows the code, and it refuses rather than skips. Runs the script with bash
//! (Git Bash on Windows); no database is needed: every case here stops before cargo is started.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use weftcheck_core::engines::CANDIDATES;
use weftcheck_core::model::Engine;

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ci/engines.sh")
}

/// bash from PATH. On Windows, Command searches System32 (where `bash.exe` is the WSL launcher) before PATH, so
/// the first non-System32 `bash.exe` on PATH (Git Bash) is taken explicitly.
fn bash() -> PathBuf {
    if cfg!(windows) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .filter(|d| !d.to_string_lossy().to_ascii_lowercase().contains("system32"))
            .map(|d| d.join("bash.exe"))
            .find(|p| p.is_file())
            .expect("Git Bash on PATH")
    } else {
        PathBuf::from("bash")
    }
}

/// The script with no WEFTCHECK_* variable inherited, plus `env`.
fn run(args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut c = Command::new(bash());
    c.arg(script()).args(args);
    for (k, _) in std::env::vars() {
        if k.starts_with("WEFTCHECK_") {
            c.env_remove(k);
        }
    }
    for (k, v) in env {
        c.env(k, v);
    }
    c.output().expect("bash runs (Git Bash on Windows)")
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// `name kind` of each table row.
fn table() -> Vec<(String, String)> {
    let src = std::fs::read_to_string(script()).unwrap();
    let block = src.split("ENGINES='").nth(1).unwrap().split('\'').next().unwrap();
    block
        .lines()
        .map(|l| {
            let f: Vec<&str> = l.split('|').collect();
            assert_eq!(f.len(), 7, "{l}");
            (f[0].to_string(), f[2].to_string())
        })
        .collect()
}

#[test]
fn the_table_lists_every_engine_and_marks_evaluations() {
    let t = table();
    let mut engines: Vec<String> = t
        .iter()
        .filter(|(_, k)| k == "engine")
        .map(|(n, _)| n.clone())
        .collect();
    let mut all: Vec<String> = Engine::ALL.iter().map(|e| e.to_string()).collect();
    engines.sort();
    all.sort();
    assert_eq!(engines, all, "ci/engines.sh must list exactly Engine::ALL as engines");
    for (n, k) in &t {
        assert!(k == "engine" || k == "evaluation", "{n}: {k}");
        if k == "evaluation" {
            assert!(
                CANDIDATES.iter().any(|c| c.name == *n),
                "{n} is evaluated but not a candidate"
            );
        }
    }
}

#[test]
fn configuration_is_detected_and_missing_engines_fail_instead_of_skipping() {
    let dir = tempfile::tempdir().unwrap();
    // A file named like the server binary is all the detection looks for.
    let exe = if cfg!(windows) { "mongod.exe" } else { "mongod" };
    std::fs::write(dir.path().join(exe), "").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path().join(exe), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let bin = dir.path().to_str().unwrap().replace('\\', "/");
    let o = run(
        &["list", "--porcelain"],
        &[("WEFTCHECK_MONGOD_BIN", &bin), ("WEFTCHECK_TIDB_URL", "root@h:4000")],
    );
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    let rows: Vec<Vec<String>> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(|l| l.split('\t').map(String::from).collect())
        .collect();
    let state = |n: &str| rows.iter().find(|r| r[0] == n).map(|r| r[2].clone()).unwrap();
    assert_eq!(state("mongodb"), "configured");
    assert_eq!(state("tidb"), "configured");
    assert_eq!(state("sqlite"), "configured");
    assert_eq!(state("valkey"), "missing");
    assert_eq!(state("sqlserver"), "missing");
    assert_eq!(rows.len(), table().len());

    // A required engine that is missing fails before any test runs.
    let o = run(&["run", "valkey"], &[]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert!(text(&o).contains("MISSING (required): valkey"), "{}", text(&o));
    assert!(!text(&o).contains("cargo test"), "{}", text(&o));
    let o = run(
        &["available", "--require", "sqlserver"],
        &[("WEFTCHECK_MSSQL_URL", "sa@h:1433")],
    );
    assert_eq!(
        o.status.code(),
        Some(2),
        "a URL without its password is not a configuration: {}",
        text(&o)
    );
    // MySQL and MariaDB share WEFTCHECK_REQUIRE_MYSQL: requiring one demands both.
    let o = run(&["run", "mysql"], &[("WEFTCHECK_MYSQL_URL", "root@h:3306")]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert!(text(&o).contains("also requires mariadb"), "{}", text(&o));

    for args in [
        &["run", "oracle"][..],
        &["run"],
        &["nonsense"],
        &["available", "--require"],
    ] {
        assert_eq!(run(args, &[]).status.code(), Some(64), "{args:?}");
    }
}

#[test]
fn the_ci_requirements_come_from_the_workflow() {
    let o = run(&["ci"], &[]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    let out = String::from_utf8_lossy(&o.stdout);
    let linux = out
        .lines()
        .find(|l| l.starts_with("test-linux:"))
        .expect("test-linux job");
    for e in Engine::ALL.iter().filter(|e| **e != Engine::Sqlite) {
        assert!(
            linux.split_whitespace().any(|w| w == e.to_string()),
            "Linux CI must require {e}: {linux}"
        );
    }
    assert!(out.lines().any(|l| l.starts_with("test-windows:")), "{out}");
}
