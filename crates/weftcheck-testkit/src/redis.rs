//! Throwaway Redis and Valkey servers for integration tests (docs/testing.md § Redis and Valkey in tests).
//!
//! The server binary comes from `WEFTCHECK_REDIS_BIN` or `WEFTCHECK_VALKEY_BIN` (the directory holding
//! `redis-server` or `valkey-server`). Each server runs in its own temporary directory, without persistence, on two
//! loopback ports: one plaintext, one TLS with a certificate from its own CA, so both modes can be tested. The
//! `default` user has a password and does setup; tests connect as `weft`, whose ACL allows only the commands
//! docs/connectors/redis.md lists. `WEFTCHECK_REQUIRE_REDIS=1` / `WEFTCHECK_REQUIRE_VALKEY=1` turn a missing
//! binary into a failure (CI sets them).

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use std::cell::Cell;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const TEST_USER: &str = "weft";
pub const TEST_PASSWORD: &str = "weft-Test-pw-1";
const ROOT_PASSWORD: &str = "root-Test-pw-1";

/// What a destination runs (a source uses the read part): docs/connectors/redis.md.
pub const WRITER_COMMANDS: &str = "+@read +info +select +time +eval +set +hset +hsetnx +rpush +sadd +zadd +xadd \
                                   +xdel +xsetid +xgroup|create +xgroup|destroy +pexpireat +pexpire +del";
pub const READER_COMMANDS: &str = "+@read +info +select";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    Redis,
    Valkey,
}

impl Flavor {
    pub fn engine(self) -> &'static str {
        match self {
            Flavor::Redis => "redis",
            Flavor::Valkey => "valkey",
        }
    }
    fn env(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Flavor::Redis => ("WEFTCHECK_REDIS_BIN", "WEFTCHECK_REQUIRE_REDIS", "redis-server"),
            Flavor::Valkey => ("WEFTCHECK_VALKEY_BIN", "WEFTCHECK_REQUIRE_VALKEY", "valkey-server"),
        }
    }
}

pub struct KvServer {
    pub flavor: Flavor,
    dir: tempfile::TempDir,
    pub port: u16,
    pub tls_port: u16,
    child: Option<Child>,
    next_db: Cell<u32>,
}

/// Databases per server: tests take a fresh one each.
const DATABASES: u32 = 64;

impl KvServer {
    /// A fresh server, or `None` (with a notice) when no binary is configured and none is required.
    pub fn start(flavor: Flavor) -> Option<KvServer> {
        let (bin_var, require_var, name) = flavor.env();
        let exe = std::env::var(bin_var)
            .ok()
            .filter(|v| !v.is_empty())
            .map(|d| {
                PathBuf::from(d).join(if cfg!(windows) {
                    format!("{name}.exe")
                } else {
                    name.into()
                })
            })
            .filter(|p| p.exists());
        let Some(exe) = exe else {
            if std::env::var(require_var).as_deref() == Ok("1") {
                panic!("{require_var}=1 but no {name} found (set {bin_var})");
            }
            eprintln!("SKIPPED: no {name} — set {bin_var} to run this test");
            return None;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let path = |f: &str| dir.path().join(f);

        // A CA and a server certificate for 127.0.0.1 and localhost.
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().unwrap()).unwrap();
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["127.0.0.1".to_string(), "localhost".to_string()])
            .unwrap()
            .signed_by(&key, &ca)
            .unwrap();
        std::fs::write(path("ca.pem"), ca.pem()).unwrap();
        std::fs::write(path("server.crt"), cert.pem()).unwrap();
        std::fs::write(path("server.key"), key.serialize_pem()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path("server.key"), std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        let (port, tls_port) = (crate::free_port(), crate::free_port());
        let mut child = Command::new(&exe)
            .args([
                "--bind",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--tls-port",
                &tls_port.to_string(),
            ])
            .arg("--tls-cert-file")
            .arg(path("server.crt"))
            .arg("--tls-key-file")
            .arg(path("server.key"))
            .arg("--tls-ca-cert-file")
            .arg(path("ca.pem"))
            .args(["--tls-auth-clients", "no", "--requirepass", ROOT_PASSWORD])
            .args([
                "--databases",
                &DATABASES.to_string(),
                "--save",
                "",
                "--appendonly",
                "no",
            ])
            .arg("--dir")
            .arg(dir.path())
            .arg("--logfile")
            .arg(path("server.log"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("start {name}: {e}"));
        let start = Instant::now();
        loop {
            let exited = child.try_wait().ok().flatten().is_some();
            if exited || start.elapsed() > Duration::from_secs(30) {
                let log = std::fs::read_to_string(path("server.log")).unwrap_or_default();
                let lines: Vec<&str> = log.lines().collect();
                panic!(
                    "{name}: start failed (exited: {exited}); log tail:\n{}",
                    lines[lines.len().saturating_sub(30)..].join("\n")
                );
            }
            if root_conn(port, 0).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let server = KvServer {
            flavor,
            dir,
            port,
            tls_port,
            child: Some(child),
            next_db: Cell::new(1),
        };
        server.acl(TEST_USER, &format!("~* {WRITER_COMMANDS}"));
        Some(server)
    }

    /// A connection as the `default` user (all rights), to set up and inspect data behind Weftcheck's back.
    pub fn conn(&self, db: u32) -> redis::Connection {
        root_conn(self.port, db).expect("connect as default")
    }

    /// A database no other test uses.
    pub fn create_database(&self) -> u32 {
        let db = self.next_db.get();
        assert!(db < DATABASES, "out of test databases");
        self.next_db.set(db + 1);
        db
    }

    /// Creates or replaces a user with the test password and these ACL rules (key patterns and commands).
    pub fn acl(&self, user: &str, rules: &str) {
        let mut c = redis::cmd("ACL");
        c.arg("SETUSER")
            .arg(user)
            .arg("reset")
            .arg("on")
            .arg(format!(">{TEST_PASSWORD}"));
        for r in rules.split_whitespace() {
            c.arg(r);
        }
        let _: () = c.query(&mut self.conn(0)).expect("ACL SETUSER");
    }

    pub fn url(&self, user: &str, db: u32) -> String {
        format!("{}://{user}@127.0.0.1:{}/{db}", self.flavor.engine(), self.port)
    }

    pub fn tls_url(&self, user: &str, db: u32) -> String {
        format!("{}://{user}@127.0.0.1:{}/{db}", self.flavor.engine(), self.tls_port)
    }

    pub fn ca_file(&self) -> PathBuf {
        self.dir.path().join("ca.pem")
    }
}

impl Drop for KvServer {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            if let Ok(mut conn) = root_conn(self.port, 0) {
                let _: redis::RedisResult<()> = redis::cmd("SHUTDOWN").arg("NOSAVE").query(&mut conn);
            }
            let start = Instant::now();
            while c.try_wait().ok().flatten().is_none() && start.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn root_conn(port: u16, db: u32) -> redis::RedisResult<redis::Connection> {
    use redis::IntoConnectionInfo;
    let info = redis::ConnectionAddr::Tcp("127.0.0.1".into(), port)
        .into_connection_info()?
        .set_redis_settings(
            redis::RedisConnectionInfo::default()
                .set_password(ROOT_PASSWORD)
                .set_db(i64::from(db))
                .set_skip_set_lib_name(),
        );
    redis::Client::open(info)?.get_connection_with_timeout(Duration::from_secs(5))
}
