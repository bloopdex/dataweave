//! Throwaway MongoDB servers for integration tests (docs/testing.md § MongoDB in tests).
//!
//! `mongod` comes from `WEFTCHECK_MONGOD_BIN` (the directory holding it). Each server is a single-node replica set
//! (transactions and snapshot reads need one) with a keyfile, so authentication is on, and a certificate from its
//! own CA, so TLS can be tested: it accepts TLS and plaintext (`preferTLS`), and the tests choose. Setup runs as a
//! root user; the tests connect as `weft`, which holds only the least-privilege role docs/connectors/mongodb.md
//! describes. `WEFTCHECK_REQUIRE_MONGODB=1` turns a missing binary into a failure (CI sets it).

use bson::{Bson, Document, doc};
use mongodb::options::{ClientOptions, Credential, ServerAddress};
use mongodb::sync::Client;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The user tests connect as, in every test database.
pub const TEST_USER: &str = "weft";
pub const TEST_PASSWORD: &str = "weft-Test-pw-1";
const ROOT_PASSWORD: &str = "root-Test-pw-1";

/// The privileges a destination needs (and a source uses a subset of): docs/connectors/mongodb.md.
pub const WRITER_ROLE: &str = "weftcheck_writer";

pub struct MongoServer {
    dir: tempfile::TempDir,
    pub port: u16,
    child: Option<Child>,
    root: Client,
    seq: Cell<u32>,
}

fn client(port: u16, credential: Option<Credential>) -> Client {
    let options = ClientOptions::builder()
        .hosts(vec![ServerAddress::Tcp {
            host: "127.0.0.1".into(),
            port: Some(port),
        }])
        .direct_connection(true)
        .credential(credential)
        .server_selection_timeout(Duration::from_secs(5))
        .build();
    Client::with_options(options).expect("client options")
}

impl MongoServer {
    /// A fresh single-node replica set, or `None` (with a notice) when no binary is configured and none is required.
    pub fn start() -> Option<MongoServer> {
        Self::launch(true)
    }

    /// A standalone server (no replica set): what Weftcheck must refuse.
    pub fn standalone() -> Option<MongoServer> {
        Self::launch(false)
    }

    fn launch(replica_set: bool) -> Option<MongoServer> {
        let exe = std::env::var("WEFTCHECK_MONGOD_BIN")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|d| Path::new(&d).join(if cfg!(windows) { "mongod.exe" } else { "mongod" }))
            .filter(|p| p.exists());
        let Some(exe) = exe else {
            if std::env::var("WEFTCHECK_REQUIRE_MONGODB").as_deref() == Ok("1") {
                panic!("WEFTCHECK_REQUIRE_MONGODB=1 but no mongod found (set WEFTCHECK_MONGOD_BIN)");
            }
            eprintln!("SKIPPED: no MongoDB — set WEFTCHECK_MONGOD_BIN to run this test");
            return None;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let path = |f: &str| dir.path().join(f);
        std::fs::create_dir(path("data")).unwrap();

        // A CA and a server certificate for 127.0.0.1 and localhost, with RSA keys (all that SChannel accepts).
        let rsa = || KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256).unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, rsa()).unwrap();
        let key = rsa();
        let cert = CertificateParams::new(vec!["127.0.0.1".to_string(), "localhost".to_string()])
            .unwrap()
            .signed_by(&key, &ca)
            .unwrap();
        std::fs::write(path("ca.pem"), ca.pem()).unwrap();
        std::fs::write(path("server.pem"), format!("{}{}", cert.pem(), key.serialize_pem())).unwrap();
        // The replica set's internal authentication key; mongod refuses one others can read.
        std::fs::write(path("keyfile"), format!("weftcheck{:016x}{:016x}", rand(), rand())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in ["keyfile", "server.pem"] {
                std::fs::set_permissions(path(f), std::fs::Permissions::from_mode(0o600)).unwrap();
            }
        }

        let port = crate::free_port();
        let mut cmd = Command::new(&exe);
        cmd.args(["--bind_ip", "127.0.0.1", "--port", &port.to_string()])
            .arg("--dbpath")
            .arg(path("data"));
        if replica_set {
            cmd.args(["--replSet", "rs0", "--keyFile"]).arg(path("keyfile"));
        } else {
            cmd.arg("--auth");
        }
        let mut child = cmd
            .args(["--tlsMode", "preferTLS", "--tlsAllowConnectionsWithoutCertificates"])
            .arg("--tlsCertificateKeyFile")
            .arg(path("server.pem"))
            .arg("--tlsCAFile")
            .arg(path("ca.pem"))
            .args(["--wiredTigerCacheSizeGB", "0.25"])
            .arg("--logpath")
            .arg(path("mongod.log"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start mongod");

        // The localhost exception allows initiating the set and creating the first user before any login.
        let anon = client(port, None);
        let admin = anon.database("admin");
        let mut wait = |what: &str, mut ok: Box<dyn FnMut() -> bool + '_>| {
            let start = Instant::now();
            while !ok() {
                let exited = child.try_wait().ok().flatten().is_some();
                if exited || start.elapsed() > Duration::from_secs(90) {
                    let log = std::fs::read_to_string(path("mongod.log")).unwrap_or_default();
                    panic!("MongoDB: {what} failed (exited: {exited}); log tail:\n{}", tail(&log));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        };
        wait(
            "start",
            Box::new(|| admin.run_command(doc! { "hello": 1 }).run().is_ok()),
        );
        if replica_set {
            let members = vec![doc! { "_id": 0, "host": format!("127.0.0.1:{port}") }];
            admin
                .run_command(doc! { "replSetInitiate": { "_id": "rs0", "members": members } })
                .run()
                .expect("replSetInitiate");
        }
        wait(
            "election",
            Box::new(|| {
                admin
                    .run_command(doc! { "hello": 1 })
                    .run()
                    .is_ok_and(|h| h.get_bool("isWritablePrimary").unwrap_or(false))
            }),
        );
        admin
            .run_command(doc! { "createUser": "root", "pwd": ROOT_PASSWORD, "roles": ["root"] })
            .run()
            .expect("create the root user");
        let root = client(
            port,
            Some(
                Credential::builder()
                    .username("root".to_string())
                    .password(ROOT_PASSWORD.to_string())
                    .source("admin".to_string())
                    .build(),
            ),
        );
        Some(MongoServer {
            dir,
            port,
            child: Some(child),
            root,
            seq: Cell::new(0),
        })
    }

    /// Runs one command as root.
    pub fn command(&self, db: &str, cmd: Document) -> Document {
        let shown = format!("{cmd}");
        self.root
            .database(db)
            .run_command(cmd)
            .run()
            .unwrap_or_else(|e| panic!("MongoDB command failed: {e}\n{shown}"))
    }

    /// Runs commands written as a JSON array (Extended JSON allowed), as root.
    pub fn run(&self, db: &str, commands: &str) {
        let json: serde_json::Value = serde_json::from_str(commands).unwrap_or_else(|e| panic!("{e}\n{commands}"));
        let Ok(Bson::Array(cmds)) = Bson::try_from(json) else {
            panic!("expected a JSON array of commands:\n{commands}");
        };
        for c in cmds {
            let Bson::Document(c) = c else {
                panic!("a command must be an object")
            };
            // The command name must come first; JSON objects arrive with their keys sorted.
            const NAMES: [&str; 6] = ["insert", "create", "update", "collMod", "delete", "createIndexes"];
            let name = c.keys().find(|k| NAMES.contains(&k.as_str())).cloned();
            let mut ordered = Document::new();
            if let Some(n) = &name {
                ordered.insert(n.clone(), c.get(n).cloned().unwrap());
            }
            ordered.extend(c.into_iter().filter(|(k, _)| Some(k) != name.as_ref()));
            self.command(db, ordered);
        }
    }

    /// A fresh database in which `weft` holds the least-privilege role.
    pub fn create_database(&self, prefix: &str) -> String {
        self.seq.set(self.seq.get() + 1);
        let db = format!("{prefix}{}_{:x}", self.seq.get(), rand() as u32);
        self.command(
            &db,
            doc! {
                "createRole": WRITER_ROLE,
                "privileges": [
                    { "resource": { "db": &db, "collection": "" },
                      "actions": ["find", "insert", "createCollection", "listCollections"] },
                    { "resource": { "db": &db, "collection": "weftcheck_lock" }, "actions": ["update", "remove"] },
                ],
                "roles": [],
            },
        );
        self.create_user(&db, TEST_USER, WRITER_ROLE);
        db
    }

    /// A user of `db` with one role (`read`, or a role created in `db`).
    pub fn create_user(&self, db: &str, user: &str, role: &str) {
        self.command(
            db,
            doc! { "createUser": user, "pwd": TEST_PASSWORD, "roles": [{ "role": role, "db": db }] },
        );
    }

    /// A spec URL as the test user.
    pub fn url(&self, db: &str) -> String {
        format!("mongodb://{TEST_USER}@127.0.0.1:{}/{db}", self.port)
    }

    /// The CA that signed the server's certificate (for `tls = "verify-full"`).
    pub fn ca_file(&self) -> PathBuf {
        self.dir.path().join("ca.pem")
    }

    /// Every document of a collection, in `_id` order.
    pub fn documents(&self, db: &str, coll: &str) -> Vec<Document> {
        self.root
            .database(db)
            .collection::<Document>(coll)
            .find(doc! {})
            .sort(doc! { "_id": 1 })
            .run()
            .expect("find")
            .map(|d| d.expect("document"))
            .collect()
    }

    /// Kills the server without a shutdown (a crash).
    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn tail(log: &str) -> String {
    let lines: Vec<&str> = log.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}

fn rand() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u8(0);
    h.finish()
}

impl Drop for MongoServer {
    fn drop(&mut self) {
        let _ = self
            .root
            .database("admin")
            .run_command(doc! { "shutdown": 1, "force": true })
            .run();
        if let Some(mut c) = self.child.take() {
            let start = Instant::now();
            while c.try_wait().ok().flatten().is_none() && start.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
