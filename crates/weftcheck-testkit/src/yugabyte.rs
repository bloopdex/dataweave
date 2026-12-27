//! A YugabyteDB server for integration tests (docs/testing.md § YugabyteDB in tests).
//!
//! YugabyteDB has no Windows build and takes about a minute to start, so the tests share one server that CI starts
//! in a container in secure mode (`yugabyted start --secure`, TLS and password authentication only), on the host
//! network so its certificate names 127.0.0.1. `WEFTCHECK_YB_CONTAINER` names that container. Setup statements run
//! as the `yugabyte` superuser through `ysqlsh` inside the container, which reads the generated password there: it
//! never leaves the container. The tests connect as a password user over TLS. `WEFTCHECK_REQUIRE_YB=1` turns a
//! missing server into a failure (CI sets it).

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// The user tests connect as (password authentication over TLS).
pub const TEST_USER: &str = "weft";
pub const TEST_PASSWORD: &str = "weft-Test-pw-1";
pub const PORT: u16 = 5433;

const CA: &str = "/home/yugabyte/var/certs/ca.crt";
// The first "Password:" line of the file yugabyted writes is the YSQL one.
const ADMIN: &str = r#"PGPASSWORD="$(sed -n 's/^Password: //p' /home/yugabyte/var/data/yugabyted_credentials.txt | head -1)" \
  exec bin/ysqlsh "host=127.0.0.1 port=5433 user=yugabyte sslmode=require dbname=$1" -v ON_ERROR_STOP=1 -qAt -f -"#;

pub struct YbServer {
    container: String,
    dir: tempfile::TempDir,
}

impl YbServer {
    /// The shared server, or `None` (with a notice) when none is configured and none is required.
    pub fn start() -> Option<YbServer> {
        let Some(container) = std::env::var("WEFTCHECK_YB_CONTAINER").ok().filter(|v| !v.is_empty()) else {
            if std::env::var("WEFTCHECK_REQUIRE_YB").as_deref() == Ok("1") {
                panic!("WEFTCHECK_REQUIRE_YB=1 but WEFTCHECK_YB_CONTAINER is not set");
            }
            eprintln!("SKIPPED: no YugabyteDB — set WEFTCHECK_YB_CONTAINER to run this test");
            return None;
        };
        let server = YbServer {
            container,
            dir: tempfile::tempdir().expect("tempdir"),
        };
        static READY: OnceLock<()> = OnceLock::new();
        READY.get_or_init(|| {
            // A new secure node takes about a minute to accept YSQL sessions: wait, bounded.
            let start = Instant::now();
            while let Err(e) = server.try_sql("yugabyte", "SELECT 1") {
                if start.elapsed() > Duration::from_secs(240) {
                    panic!(
                        "YugabyteDB in container {} did not accept sessions: {e}",
                        server.container
                    );
                }
                std::thread::sleep(Duration::from_secs(2));
            }
            server.exec(
                "yugabyte",
                &format!(
                    "DO $$ BEGIN IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{TEST_USER}') THEN \
                     CREATE ROLE {TEST_USER} LOGIN PASSWORD '{TEST_PASSWORD}'; END IF; END $$"
                ),
            );
        });
        let out = Command::new("docker")
            .args(["cp", &format!("{}:{CA}", server.container)])
            .arg(server.ca_file())
            .output()
            .expect("run docker cp");
        assert!(
            out.status.success(),
            "docker cp of the CA: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Some(server)
    }

    fn try_sql(&self, db: &str, sql: &str) -> Result<String, String> {
        // Concurrent DDL from parallel tests fails on YugabyteDB (CI: "Keyspace … already exists" for distinct
        // names), so setup statements run one at a time.
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let mut child = Command::new("docker")
            .args(["exec", "-i", &self.container, "sh", "-c", ADMIN, "sh", db])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(sql.as_bytes())
            .map_err(|e| e.to_string())?;
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).into_owned())
        }
    }

    /// Runs statements as the superuser, or returns the server's error.
    pub fn try_exec(&self, db: &str, sql: &str) -> Result<(), String> {
        self.try_sql(db, sql).map(drop)
    }

    /// Runs statements as the superuser; then lets the test user use every table in the database.
    pub fn exec(&self, db: &str, sql: &str) {
        self.try_sql(db, sql)
            .unwrap_or_else(|e| panic!("SQL failed: {e}\n{sql}"));
        if db != "yugabyte" {
            self.try_sql(db, &format!("GRANT ALL ON ALL TABLES IN SCHEMA public TO {TEST_USER}"))
                .unwrap_or_else(|e| panic!("grant failed: {e}"));
        }
    }

    /// The single value of a query run as the superuser.
    pub fn scalar(&self, db: &str, sql: &str) -> String {
        let out = self
            .try_sql(db, sql)
            .unwrap_or_else(|e| panic!("SQL failed: {e}\n{sql}"));
        out.lines().next().unwrap_or_default().to_string()
    }

    /// A fresh database, named from `prefix`, that the test user may create schemas in and write to.
    pub fn create_database(&self, prefix: &str) -> String {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "{prefix}_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        // When it races with DDL elsewhere (a Weftcheck run creating its ledger), YugabyteDB retries CREATE DATABASE
        // internally and the retry can report the database its first attempt made as "already exists" (CI). The
        // name is unique to this process, so an existing database of that name is the one just created.
        if let Err(e) = self.try_sql("yugabyte", &format!("CREATE DATABASE {name}")) {
            let made = self.scalar(
                "yugabyte",
                &format!("SELECT count(*) FROM pg_database WHERE datname = '{name}'"),
            );
            assert!(
                e.contains("already exists") && made == "1",
                "CREATE DATABASE {name}: {e}"
            );
        }
        self.exec(
            &name,
            &format!("GRANT ALL ON DATABASE {name} TO {TEST_USER}; GRANT ALL ON SCHEMA public TO {TEST_USER}"),
        );
        name
    }

    /// A spec URL as the test user.
    pub fn url(&self, db: &str) -> String {
        format!("postgresql://{TEST_USER}@127.0.0.1:{PORT}/{db}")
    }

    /// The CA certificate that signed the server's certificate (for `tls = "verify-full"`).
    pub fn ca_file(&self) -> PathBuf {
        self.dir.path().join("ca.crt")
    }
}
