//! YugabyteDB YSQL and the PostgreSQL connector (docs/adr/013-yugabytedb.md, docs/adr/015-…): the connector
//! identifies every server it connects to, so `engine = "postgres"` against YugabyteDB is refused with the reason.
//! The 3.0 evaluation that ran the connector unchanged against YugabyteDB is recorded in
//! docs/3.0/yugabytedb-evaluation.md. Each check prints a `finding:` line, so the CI log is the evidence.
//!
//! `WEFTCHECK_YB_URL` is `user@host:port` of a YugabyteDB server (CI: the official image, pinned by digest);
//! `WEFTCHECK_REQUIRE_YB=1` turns a missing server into a failure.

use weftcheck_core::spec;

struct Yb {
    user: String,
    host: String,
    port: u16,
}

impl Yb {
    fn from_env() -> Option<Yb> {
        let Some(url) = std::env::var("WEFTCHECK_YB_URL").ok().filter(|v| !v.is_empty()) else {
            if std::env::var("WEFTCHECK_REQUIRE_YB").as_deref() == Ok("1") {
                panic!("WEFTCHECK_REQUIRE_YB=1 but WEFTCHECK_YB_URL is not set");
            }
            eprintln!("SKIPPED: no YugabyteDB — set WEFTCHECK_YB_URL to run this evaluation");
            return None;
        };
        let (user, hp) = url.split_once('@').expect("user@host:port");
        let (host, port) = hp.rsplit_once(':').expect("user@host:port");
        let yb = Yb {
            user: user.into(),
            host: host.into(),
            port: port.parse().expect("port"),
        };
        // A new single-node server takes a while to accept YSQL sessions: wait, bounded.
        let start = std::time::Instant::now();
        loop {
            match yb
                .try_client("yugabyte")
                .and_then(|mut c| c.simple_query("SELECT 1").map(drop))
            {
                Ok(()) => break,
                Err(_) if start.elapsed() < std::time::Duration::from_secs(180) => {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
                Err(e) => panic!("YugabyteDB at {hp} did not accept sessions within 180 s: {e}"),
            }
        }
        Some(yb)
    }

    fn try_client(&self, db: &str) -> Result<postgres::Client, postgres::Error> {
        postgres::Client::connect(
            &format!("host={} port={} user={} dbname={db}", self.host, self.port, self.user),
            postgres::NoTls,
        )
    }

    fn client(&self, db: &str) -> postgres::Client {
        self.try_client(db)
            .unwrap_or_else(|e| panic!("connect to YugabyteDB: {e}"))
    }

    fn create_database(&self, name: &str) {
        let mut c = self.client("yugabyte");
        for sql in [
            format!("DROP DATABASE IF EXISTS {name}"),
            format!("CREATE DATABASE {name}"),
        ] {
            c.batch_execute(&sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
    }

    fn url(&self, db: &str) -> String {
        format!("postgres://{}@{}:{}/{db}", self.user, self.host, self.port)
    }
}

#[test]
fn the_postgresql_connector_refuses_yugabytedb() {
    let Some(yb) = Yb::from_env() else { return };
    let version: String = yb.client("yugabyte").query_one("SELECT version()", &[]).unwrap().get(0);
    eprintln!("finding: server: {version}");
    assert!(version.contains("-YB-"), "{version}");

    yb.create_database("ident");
    let ep = spec::parse_endpoint(
        &format!("[endpoint]\nengine = \"postgres\"\nurl = \"{}\"\n", yb.url("ident")),
        None,
    )
    .unwrap();
    for (role, r) in [
        ("source", weftcheck_connectors::open_source(&ep).err()),
        ("destination", weftcheck_connectors::open_destination(&ep).err()),
    ] {
        let e = r.unwrap_or_else(|| panic!("engine = \"postgres\" opened YugabyteDB as a {role}"));
        eprintln!("finding: identity ({role}): refused — {e}");
        assert!(e.message.contains("the server is YugabyteDB 20"), "{e}");
        assert!(e.message.ends_with("not PostgreSQL"), "{e}");
    }

    // Observation, not a check: the plan of one key-range page, as verification reads one per batch. YSQL shards a
    // primary key by hash unless it is declared ASC/DESC; a hash key cannot serve a range.
    let mut c = yb.client("ident");
    for (table, key) in [("paged_hash", "id"), ("paged_range", "id ASC")] {
        let plan = c
            .batch_execute(&format!(
                "CREATE TABLE {table} (id int, v text, PRIMARY KEY ({key})); \
                 INSERT INTO {table} SELECT g, 'v' FROM generate_series(1, 1000) g; ANALYZE {table}"
            ))
            .and_then(|()| {
                c.query(
                    &format!(
                        "EXPLAIN SELECT s.v FROM {table} AS s WHERE (s.id) > (10) AND (s.id) <= (20) ORDER BY s.id"
                    ),
                    &[],
                )
            })
            .map(|rows| {
                rows.iter()
                    .map(|r| r.get::<_, String>(0).trim().to_string())
                    .collect::<Vec<_>>()
                    .join(" | ")
            });
        eprintln!(
            "observation: range page on PRIMARY KEY ({key}): {}",
            plan.unwrap_or_else(|e| format!("{e:?}"))
        );
    }
}
