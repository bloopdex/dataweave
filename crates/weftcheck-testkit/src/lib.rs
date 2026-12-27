//! Throwaway PostgreSQL clusters for integration tests (docs/testing.md § PostgreSQL in tests).
//!
//! Binaries come from `WEFTCHECK_PG_BIN` or `PATH`. Without them a test gets `None` and prints a loud skip
//! notice — unless `WEFTCHECK_REQUIRE_PG=1`, which turns a missing PostgreSQL into a failure (CI sets it).

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub mod cockroach;
pub mod mongodb;
pub mod mssql;
pub mod mysql;
pub mod redis;
pub mod yugabyte;
pub use mysql::{Flavor, MyServer};

pub struct PgCluster {
    bin: PathBuf,
    dir: tempfile::TempDir,
    port: u16,
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn find_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("WEFTCHECK_PG_BIN") {
        let p = PathBuf::from(p);
        return p.join(exe("initdb")).exists().then_some(p);
    }
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).find(|p| p.join(exe("initdb")).exists()))
}

pub(crate) fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("no free port")
}

impl PgCluster {
    /// Starts a fresh cluster, or returns `None` (with a notice) when PostgreSQL is unavailable and not required.
    pub fn start() -> Option<PgCluster> {
        let Some(bin) = find_bin() else {
            if std::env::var("WEFTCHECK_REQUIRE_PG").as_deref() == Ok("1") {
                panic!("WEFTCHECK_REQUIRE_PG=1 but no PostgreSQL binaries found (set WEFTCHECK_PG_BIN)");
            }
            eprintln!("SKIPPED: PostgreSQL binaries not found — set WEFTCHECK_PG_BIN to run this test");
            return None;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        let out = Command::new(bin.join(exe("initdb")))
            .args(["-D"])
            .arg(&data)
            .args([
                "-U",
                "postgres",
                "-A",
                "trust",
                "-E",
                "UTF8",
                "--no-locale",
                "--no-sync",
            ])
            .stdout(Stdio::null())
            .output()
            .expect("run initdb");
        assert!(
            out.status.success(),
            "initdb failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let cluster = PgCluster {
            bin,
            dir,
            port: free_port(),
        };
        cluster.pg_ctl_start();
        Some(cluster)
    }

    pub fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn pg_ctl_start(&self) {
        let opts = format!(
            "-p {} -c listen_addresses=127.0.0.1 -c unix_socket_directories= -c fsync=off -c max_connections=50",
            self.port
        );
        let out = Command::new(self.bin.join(exe("pg_ctl")))
            .arg("-D")
            .arg(self.data_dir())
            .args(["-o", &opts, "-l"])
            .arg(self.dir.path().join("server.log"))
            .args(["-w", "-t", "60", "start"])
            // Never pipe: on Windows the server inherits pg_ctl's handles, so a pipe would never reach EOF.
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run pg_ctl start");
        assert!(out.success(), "pg_ctl start failed:\n{}", self.log());
    }

    fn pg_ctl_stop(&self, mode: &str) {
        let _ = Command::new(self.bin.join(exe("pg_ctl")))
            .arg("-D")
            .arg(self.data_dir())
            .args(["-m", mode, "-w", "stop"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    /// Stops the server abruptly, as a crash would (failure injection).
    pub fn crash(&self) {
        self.pg_ctl_stop("immediate");
    }

    /// Starts the server again after `crash`.
    pub fn restart(&self) {
        self.pg_ctl_start();
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// A connection URL for a database on this cluster, as a user would write it in a spec.
    pub fn url(&self, db: &str) -> String {
        format!("postgres://postgres@127.0.0.1:{}/{db}", self.port)
    }

    pub fn client(&self, db: &str) -> postgres::Client {
        postgres::Client::connect(
            &format!("host=127.0.0.1 port={} user=postgres dbname={db}", self.port),
            postgres::NoTls,
        )
        .expect("connect to test cluster")
    }

    pub fn create_database(&self, name: &str) {
        self.client("postgres")
            .batch_execute(&format!("CREATE DATABASE \"{name}\""))
            .expect("create database");
    }

    /// Runs SQL in a database (setup and fault injection).
    pub fn exec(&self, db: &str, sql: &str) {
        self.client(db).batch_execute(sql).unwrap_or_else(|e| {
            panic!(
                "SQL failed: {}\n{sql}",
                e.as_db_error().map_or(e.to_string(), |d| d.message().to_string())
            )
        });
    }

    pub fn scalar_i64(&self, db: &str, sql: &str) -> i64 {
        self.client(db).query_one(sql, &[]).expect("query").get(0)
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("server.log")).unwrap_or_default()
    }

    pub fn bin_dir(&self) -> &Path {
        &self.bin
    }
}

impl Drop for PgCluster {
    fn drop(&mut self) {
        self.pg_ctl_stop("immediate");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cluster_starts_answers_survives_a_crash_and_restarts() {
        let Some(pg) = PgCluster::start() else { return };
        pg.create_database("probe");
        pg.exec("probe", "CREATE TABLE t(x int); INSERT INTO t VALUES (1), (2);");
        assert_eq!(pg.scalar_i64("probe", "SELECT count(*) FROM t"), 2);
        pg.crash();
        assert!(
            postgres::Client::connect(
                &format!("host=127.0.0.1 port={} user=postgres dbname=probe", pg.port()),
                postgres::NoTls
            )
            .is_err()
        );
        pg.restart();
        assert_eq!(pg.scalar_i64("probe", "SELECT count(*) FROM t"), 2);
    }
}
