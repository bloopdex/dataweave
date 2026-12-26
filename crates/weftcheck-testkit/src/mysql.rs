//! MySQL, MariaDB and TiDB servers for integration tests (docs/testing.md § Database servers in tests).
//!
//! Either a throwaway local server started from binaries (`WEFTCHECK_MYSQL_BIN`, `WEFTCHECK_MARIADB_BIN`: the
//! directory holding `mysqld` or `mariadbd`), or an existing server given by URL (`WEFTCHECK_MYSQL_URL`,
//! `WEFTCHECK_MARIADB_URL`: `root@host:port`, password in `WEFTCHECK_MYSQL_ROOT_PASSWORD` /
//! `WEFTCHECK_MARIADB_ROOT_PASSWORD`), as CI service containers provide. Tests on an existing server use databases
//! with a random suffix and drop them afterwards. `WEFTCHECK_REQUIRE_MYSQL=1` turns a missing MySQL or MariaDB server
//! into a failure. TiDB has no Windows build and no local mode: only `WEFTCHECK_TIDB_URL` (`root@host:port`), with
//! `WEFTCHECK_REQUIRE_TIDB=1`.

use mysql::prelude::Queryable;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    Mysql,
    Mariadb,
    Tidb,
}

impl Flavor {
    pub fn name(self) -> &'static str {
        match self {
            Flavor::Mysql => "mysql",
            Flavor::Mariadb => "mariadb",
            Flavor::Tidb => "tidb",
        }
    }
    fn env(self, suffix: &str) -> Option<String> {
        std::env::var(format!("WEFTCHECK_{}_{suffix}", self.name().to_uppercase()))
            .ok()
            .filter(|v| !v.is_empty())
    }
}

pub struct MyServer {
    pub flavor: Flavor,
    host: String,
    port: u16,
    root_password: Option<String>,
    child: Option<Child>,
    dir: Option<tempfile::TempDir>,
    created: std::cell::RefCell<Vec<String>>,
}

/// The user tests connect as: password authentication, the way a real deployment connects.
pub const TEST_USER: &str = "weft";
pub const TEST_PASSWORD: &str = "weft-Test-pw-1";

impl MyServer {
    /// A server for `flavor`, or `None` (with a notice) when none is configured and none is required.
    pub fn start(flavor: Flavor) -> Option<MyServer> {
        let server = if let Some(url) = flavor.env("URL") {
            Some(Self::external(flavor, &url))
        } else if flavor == Flavor::Tidb {
            None
        } else {
            flavor.env("BIN").map(|bin| Self::local(flavor, PathBuf::from(bin)))
        };
        let Some(server) = server else {
            let require = if flavor == Flavor::Tidb {
                "WEFTCHECK_REQUIRE_TIDB"
            } else {
                "WEFTCHECK_REQUIRE_MYSQL"
            };
            if std::env::var(require).as_deref() == Ok("1") {
                panic!("{require}=1 but no {} server is configured", flavor.name());
            }
            let upper = flavor.name().to_uppercase();
            // TiDB has no local mode: only a server URL.
            let how = if flavor == Flavor::Tidb {
                format!("WEFTCHECK_{upper}_URL")
            } else {
                format!("WEFTCHECK_{upper}_BIN or WEFTCHECK_{upper}_URL")
            };
            eprintln!("SKIPPED: no {} server — set {how} to run this test", flavor.name());
            return None;
        };
        server.wait_ready();
        // CREATE USER IF NOT EXISTS is idempotent on a shared server.
        server.exec(&format!(
            "CREATE USER IF NOT EXISTS '{TEST_USER}'@'%' IDENTIFIED BY '{TEST_PASSWORD}'"
        ));
        if flavor == Flavor::Tidb {
            // Off by default: TiDB parses CHECK constraints and ignores them unless this is on.
            server.exec("SET GLOBAL tidb_enable_check_constraint = ON");
        }
        Some(server)
    }

    fn external(flavor: Flavor, url: &str) -> MyServer {
        let (user, hostport) = url.split_once('@').expect("URL is root@host:port");
        assert_eq!(user, "root", "the test server URL must name root");
        let (host, port) = hostport.rsplit_once(':').expect("URL is root@host:port");
        MyServer {
            flavor,
            host: host.into(),
            port: port.parse().expect("port"),
            root_password: flavor.env("ROOT_PASSWORD"),
            child: None,
            dir: None,
            created: Default::default(),
        }
    }

    fn local(flavor: Flavor, bin: PathBuf) -> MyServer {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        let exe = |n: &str| {
            bin.join(if cfg!(windows) {
                format!("{n}.exe")
            } else {
                n.to_string()
            })
        };
        let init = match flavor {
            Flavor::Mysql => Command::new(exe("mysqld"))
                .arg("--no-defaults")
                .arg("--initialize-insecure")
                .arg(format!("--datadir={}", data.display()))
                .output(),
            Flavor::Mariadb => Command::new(exe("mariadb-install-db"))
                .arg(format!("--datadir={}", data.display()))
                .output(),
            Flavor::Tidb => unreachable!("TiDB runs only as an existing server"),
        }
        .expect("initialize the data directory");
        assert!(
            init.status.success(),
            "{} initialization failed: {}",
            flavor.name(),
            String::from_utf8_lossy(&init.stderr)
        );
        let port = crate::free_port();
        let server = match flavor {
            Flavor::Mysql => exe("mysqld"),
            Flavor::Mariadb => exe("mariadbd"),
            Flavor::Tidb => unreachable!("TiDB runs only as an existing server"),
        };
        let mut cmd = Command::new(server);
        cmd.arg("--no-defaults")
            .arg(format!("--datadir={}", data.display()))
            .arg(format!("--port={port}"))
            .arg("--bind-address=127.0.0.1")
            .arg(format!("--socket={}", dir.path().join("s.sock").display()))
            .arg(format!("--log-error={}", dir.path().join("server.log").display()))
            .arg("--innodb-flush-log-at-trx-commit=2");
        if flavor == Flavor::Mysql {
            cmd.arg("--mysqlx=OFF");
        }
        let child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the server");
        MyServer {
            flavor,
            host: "127.0.0.1".into(),
            port,
            root_password: None,
            child: Some(child),
            dir: Some(dir),
            created: Default::default(),
        }
    }

    fn root_opts(&self, db: Option<&str>) -> mysql::Opts {
        mysql::OptsBuilder::new()
            .ip_or_hostname(Some(self.host.clone()))
            .tcp_port(self.port)
            .user(Some("root"))
            .pass(self.root_password.clone())
            .db_name(db.map(str::to_string))
            .prefer_socket(false)
            .init(vec!["SET time_zone = '+00:00'"])
            .into()
    }

    fn wait_ready(&self) {
        let start = Instant::now();
        loop {
            match mysql::Conn::new(self.root_opts(None)) {
                Ok(_) => return,
                Err(e) if start.elapsed() > Duration::from_secs(90) => {
                    panic!("{} did not accept connections: {e}\n{}", self.flavor.name(), self.log())
                }
                Err(_) => std::thread::sleep(Duration::from_millis(250)),
            }
        }
    }

    pub fn admin(&self, db: Option<&str>) -> mysql::Conn {
        mysql::Conn::new(self.root_opts(db)).expect("connect as root")
    }

    /// Runs statements as root (setup and fault injection); `;`-separated, executed one at a time.
    pub fn exec(&self, sql: &str) {
        let mut c = self.admin(None);
        for s in sql.split(";\n").map(str::trim).filter(|s| !s.is_empty()) {
            c.query_drop(s).unwrap_or_else(|e| panic!("SQL failed: {e}\n{s}"));
        }
    }

    /// Creates a fresh database, grants the test user everything on it, and returns its (unique) name.
    pub fn create_database(&self, prefix: &str) -> String {
        let name = format!("{prefix}_{:08x}", rand_u32());
        self.exec(&format!(
            "CREATE DATABASE `{name}` CHARACTER SET utf8mb4;\nGRANT ALL ON `{name}`.* TO '{TEST_USER}'@'%'"
        ));
        self.created.borrow_mut().push(name.clone());
        name
    }

    /// Runs `;`-separated statements in a database as root.
    pub fn exec_in(&self, db: &str, sql: &str) {
        let mut c = self.admin(Some(db));
        for s in sql.split(";\n").map(str::trim).filter(|s| !s.is_empty()) {
            c.query_drop(s).unwrap_or_else(|e| panic!("SQL failed: {e}\n{s}"));
        }
    }

    pub fn scalar_i64(&self, db: &str, sql: &str) -> i64 {
        self.admin(Some(db))
            .query_first::<i64, _>(sql)
            .expect("query")
            .expect("a row")
    }

    /// A spec URL for a database, as the test user.
    pub fn url(&self, db: &str) -> String {
        format!("{}://{TEST_USER}@{}:{}/{db}", self.flavor.name(), self.host, self.port)
    }

    pub fn log(&self) -> String {
        self.dir
            .as_ref()
            .and_then(|d| std::fs::read_to_string(d.path().join("server.log")).ok())
            .unwrap_or_default()
    }
}

fn rand_u32() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u8(0);
    h.finish() as u32
}

impl Drop for MyServer {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            // MySQL 8 on Windows runs mysqld as a monitor that spawns the real server: killing the monitor would
            // orphan the server. Shut down cleanly, then kill the whole tree if it is still there.
            if let Ok(mut c) = mysql::Conn::new(self.root_opts(None)) {
                let _ = c.query_drop("SHUTDOWN");
            }
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(100));
            }
            if matches!(child.try_wait(), Ok(None)) {
                #[cfg(windows)]
                let _ = Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &child.id().to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = child.kill();
            }
            let _ = child.wait();
        } else if let Ok(mut c) = mysql::Conn::new(self.root_opts(None)) {
            for db in self.created.borrow().iter() {
                let _ = c.query_drop(format!("DROP DATABASE IF EXISTS `{db}`"));
            }
        }
    }
}
