//! Throwaway CockroachDB nodes for integration tests (docs/testing.md § CockroachDB in tests).
//!
//! The `cockroach` binary comes from `WEFTCHECK_CRDB_BIN` (the directory holding it). Each node runs in secure mode
//! with its own CA, so tests exercise TLS and password authentication the way a deployment does: setup statements
//! run as `root` through `cockroach sql` with a client certificate, and the tests connect as a password user.
//! `WEFTCHECK_REQUIRE_CRDB=1` turns a missing binary into a failure (CI sets it).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The user tests connect as (password authentication over TLS).
pub const TEST_USER: &str = "weft";
pub const TEST_PASSWORD: &str = "weft-Test-pw-1";

pub struct CrdbServer {
    exe: PathBuf,
    dir: tempfile::TempDir,
    pub port: u16,
    child: Option<Child>,
}

impl CrdbServer {
    /// A fresh node, or `None` (with a notice) when no binary is configured and none is required.
    pub fn start() -> Option<CrdbServer> {
        let exe = std::env::var("WEFTCHECK_CRDB_BIN")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|d| Path::new(&d).join(if cfg!(windows) { "cockroach.exe" } else { "cockroach" }))
            .filter(|p| p.exists());
        let Some(exe) = exe else {
            if std::env::var("WEFTCHECK_REQUIRE_CRDB").as_deref() == Ok("1") {
                panic!("WEFTCHECK_REQUIRE_CRDB=1 but no cockroach binary found (set WEFTCHECK_CRDB_BIN)");
            }
            eprintln!("SKIPPED: no CockroachDB — set WEFTCHECK_CRDB_BIN to run this test");
            return None;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let certs = dir.path().join("certs");
        let ca_key = dir.path().join("ca.key");
        let cert = |args: &[&str]| {
            let out = Command::new(&exe)
                .arg("cert")
                .args(args)
                .arg(format!("--certs-dir={}", certs.display()))
                .arg(format!("--ca-key={}", ca_key.display()))
                .output()
                .expect("run cockroach cert");
            assert!(
                out.status.success(),
                "cockroach cert {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        cert(&["create-ca"]);
        cert(&["create-node", "127.0.0.1", "localhost"]);
        cert(&["create-client", "root"]);
        let port = crate::free_port();
        let child = Command::new(&exe)
            .arg("start-single-node")
            .arg(format!("--certs-dir={}", certs.display()))
            .arg(format!("--listen-addr=127.0.0.1:{port}"))
            .arg("--http-addr=127.0.0.1:0")
            .arg(format!("--store=path={}", dir.path().join("store").display()))
            .args(["--cache=128MiB", "--max-sql-memory=256MiB"])
            .arg(format!("--log-dir={}", dir.path().join("logs").display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start cockroach");
        let node = CrdbServer {
            exe,
            dir,
            port,
            child: Some(child),
        };
        let start = Instant::now();
        while let Err(e) = node.try_sql(None, "SELECT 1") {
            if start.elapsed() > Duration::from_secs(90) {
                panic!("CockroachDB did not accept connections: {e}");
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        node.exec(
            None,
            &format!("CREATE USER IF NOT EXISTS {TEST_USER} WITH PASSWORD '{TEST_PASSWORD}'"),
        );
        Some(node)
    }

    fn try_sql(&self, db: Option<&str>, sql: &str) -> Result<String, String> {
        let mut cmd = Command::new(&self.exe);
        cmd.arg("sql")
            .arg(format!("--certs-dir={}", self.dir.path().join("certs").display()))
            .arg(format!("--host=127.0.0.1:{}", self.port))
            .args(["--format=tsv", "--execute", sql]);
        if let Some(db) = db {
            cmd.arg(format!("--database={db}"));
        }
        let out = cmd.output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).into_owned())
        }
    }

    /// Runs statements as root; then lets the test user use everything in the database.
    pub fn exec(&self, db: Option<&str>, sql: &str) {
        self.try_sql(db, sql)
            .unwrap_or_else(|e| panic!("SQL failed: {e}\n{sql}"));
        if let Some(db) = db {
            self.try_sql(
                Some(db),
                &format!("GRANT ALL ON ALL TABLES IN SCHEMA public TO {TEST_USER}"),
            )
            .unwrap_or_else(|e| panic!("grant failed: {e}"));
        }
    }

    /// The single value of a query run as root.
    pub fn scalar(&self, db: &str, sql: &str) -> String {
        let out = self
            .try_sql(Some(db), sql)
            .unwrap_or_else(|e| panic!("SQL failed: {e}\n{sql}"));
        out.lines().nth(1).unwrap_or_default().to_string()
    }

    /// A fresh database the test user may create schemas in and write to.
    pub fn create_database(&self, name: &str) {
        self.exec(
            None,
            &format!("CREATE DATABASE {name}; GRANT ALL ON DATABASE {name} TO {TEST_USER}"),
        );
    }

    /// A spec URL as the test user.
    pub fn url(&self, db: &str) -> String {
        format!("postgresql://{TEST_USER}@127.0.0.1:{}/{db}", self.port)
    }

    /// The CA certificate that signed the node's certificate (for `tls = "verify-full"`).
    pub fn ca_file(&self) -> PathBuf {
        self.dir.path().join("certs").join("ca.crt")
    }

    /// Kills the node without a shutdown (a crash).
    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for CrdbServer {
    fn drop(&mut self) {
        self.kill();
    }
}
