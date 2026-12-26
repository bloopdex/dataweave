//! Evaluation of YugabyteDB YSQL through the existing PostgreSQL connector (docs/adr/013-yugabytedb.md): the
//! connector is used unchanged, with `engine = "postgres"`, against a real YugabyteDB server. Each check prints a
//! `finding:` line, so the CI log is the evidence; the test fails if any check fails.
//!
//! `WEFTCHECK_YB_URL` is `user@host:port` of a YugabyteDB server (CI: the official image, pinned by digest);
//! `WEFTCHECK_REQUIRE_YB=1` turns a missing server into a failure.

use weftcheck_core::adapter::{Destination, Source};
use weftcheck_core::events::NullSink;
use weftcheck_core::spec::{self, Spec};
use weftcheck_core::verify::Status;
use weftcheck_core::{plan, run, verify};
use weftcheck_postgres::{PgDestination, PgSource};
use weftcheck_testkit::PgCluster;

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

const DDL: &str = "CREATE TABLE customers (id integer PRIMARY KEY, email varchar(100) NOT NULL, name varchar(100), \
     balance numeric(12,2) NOT NULL, created timestamp NOT NULL, at timestamptz, active boolean NOT NULL, note text, \
     payload bytea, uid uuid, doc jsonb, big bigint, f double precision, born date); \
     CREATE TABLE orders (id integer PRIMARY KEY, customer_id integer NOT NULL REFERENCES customers (id), \
     amount numeric(10,2) NOT NULL, placed_on date NOT NULL, status varchar(20) NOT NULL);";

const ROWS: &str = "INSERT INTO customers VALUES \
     (1, 'ann@example.com', 'Ann', 0.01, '2024-01-01 00:00:00', '2024-01-01 00:00:00+00', true, NULL, NULL, NULL, NULL, \
      9223372036854775807, 0.1, '1000-01-01'), \
     (2, 'zoë@exämple.com', 'Zoë 🌍', 9999999999.99, '2024-02-29 13:05:00.000001', '2024-02-29 13:05:00.000001+05:30', \
      false, E'tab\\there\\nnewline', '\\x00ff'::bytea, 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', '{\"a\": [1, 2.5, null]}', \
      -9223372036854775808, -1e308, '2024-02-29'), \
     (3, 'c@example.com', NULL, 100.00, '1999-12-31 23:59:59.999999', NULL, true, 'trailing  ', '\\x'::bytea, NULL, \
      '{}', 0, 'NaN', '9999-12-31'); \
     INSERT INTO orders VALUES (10, 1, 12.50, '2024-03-01', 'paid'), (11, 1, 0.01, '2024-03-02', 'new'), \
     (12, 3, 99999999.99, '1000-01-01', 'new');";

const BODY: &str = "[run]\nbatch_size = 2\n\
     [[target]]\ntable = \"customers\"\nfrom = \"customers\"\n[target.columns]\nid = \"id\"\nemail = \"email\"\n\
     name = \"name\"\nbalance = \"balance\"\ncreated = \"created\"\nat = \"at\"\nactive = \"active\"\nnote = \"note\"\n\
     payload = \"payload\"\nuid = \"uid\"\ndoc = \"doc\"\nbig = \"big\"\nf = \"f\"\nborn = \"born\"\n\
     [[target]]\ntable = \"orders\"\nfrom = \"orders\"\n[target.columns]\nid = \"id\"\n\
     customer_id = \"ref('customers', customer_id)\"\namount = \"amount\"\nplaced_on = \"placed_on\"\nstatus = \"status\"\n";

fn spec(src_url: &str, dst_url: &str) -> Spec {
    let text = format!(
        "version = 1\n[source]\nengine = \"postgres\"\nurl = \"{src_url}\"\n\
         [destination]\nengine = \"postgres\"\nurl = \"{dst_url}\"\n{BODY}"
    );
    spec::parse(&text, None).unwrap_or_else(|e| panic!("{e:?}"))
}

/// Copy, verify (must pass), damage one value, verify again (must fail on that row).
fn workflow(spec: &Spec, tamper: impl FnOnce()) -> Result<String, String> {
    fn e(what: &str) -> impl Fn(weftcheck_core::Error) -> String + '_ {
        move |e| format!("{what}: {} {:?}", e.message, e.diagnostics)
    }
    let mut src = PgSource::connect(&spec.source).map_err(e("connect source"))?;
    let mut dst = PgDestination::connect(&spec.destination).map_err(e("connect destination"))?;
    let (s, d) = (
        src.discover().map_err(e("discover source"))?,
        dst.discover().map_err(e("discover destination"))?,
    );
    let plan = plan::compile(spec, &s, &d).map_err(e("compile"))?;
    let r = run::run(spec, &plan, &mut src, &mut dst, &mut NullSink).map_err(e("run"))?;
    let written: Vec<i64> = r.targets.iter().map(|t| t.written).collect();
    if written != [3, 3] {
        return Err(format!("written {written:?}"));
    }
    let v = verify::verify(spec, &plan, Some(&r.run_id), &mut src, &mut dst, &mut NullSink).map_err(e("verify"))?;
    if v.status != Status::Passed {
        return Err(format!("verification {:?}: {:#}", v.status, v.report));
    }
    tamper();
    let v = verify::verify(spec, &plan, Some(&r.run_id), &mut src, &mut dst, &mut NullSink).map_err(e("re-verify"))?;
    if v.status != Status::Failed {
        return Err(format!("tampering not found: {:#}", v.report));
    }
    Ok(format!("{written:?} rows copied, verified, tampering found"))
}

#[test]
fn the_postgresql_connector_against_yugabytedb() {
    let Some(yb) = Yb::from_env() else { return };
    let mut findings: Vec<(&str, Result<String, String>)> = Vec::new();

    let version: String = yb.client("yugabyte").query_one("SELECT version()", &[]).unwrap().get(0);
    findings.push((
        "identity",
        if version.contains("-YB-") {
            Ok(version.clone())
        } else {
            Err(version.clone())
        },
    ));

    // Discovery and types: the catalog queries of the connector, on YSQL's pg_catalog.
    yb.create_database("eval_types");
    yb.client("eval_types").batch_execute(&format!("{DDL}{ROWS}")).unwrap();
    let types = (|| {
        let sp = spec(&yb.url("eval_types"), &yb.url("eval_types"));
        let mut src = PgSource::connect(&sp.source).map_err(|e| e.message)?;
        let d = src.discover().map_err(|e| e.message)?;
        let t = d.tables.get("customers").ok_or("customers not discovered")?;
        let cols: Vec<String> = t.columns.iter().map(|c| format!("{} {:?}", c.name, c.ty)).collect();
        let orders = d.tables.get("orders").ok_or("orders not discovered")?;
        if t.primary_key != ["id"] || orders.foreign_keys.len() != 1 {
            return Err(format!(
                "keys: pk {:?}, orders fks {:?}",
                t.primary_key, orders.foreign_keys
            ));
        }
        Ok(cols.join(", "))
    })();
    findings.push(("discovery", types));

    // YugabyteDB → YugabyteDB.
    yb.create_database("eval_dst");
    yb.client("eval_dst").batch_execute(DDL).unwrap();
    let sp = spec(&yb.url("eval_types"), &yb.url("eval_dst"));
    findings.push((
        "yugabytedb → yugabytedb",
        workflow(&sp, || {
            yb.client("eval_dst")
                .batch_execute("UPDATE customers SET email = 'tampered@example.com' WHERE id = 2")
                .unwrap()
        }),
    ));

    // The run lock: a second destination on the same database must be refused while the first holds it.
    let lock = (|| {
        let mut a = PgDestination::connect(&sp.destination).map_err(|e| e.message)?;
        let mut b = PgDestination::connect(&sp.destination).map_err(|e| e.message)?;
        a.lock().map_err(|e| format!("first lock: {}", e.message))?;
        match b.lock() {
            Ok(()) => Err("a second process took the lock while the first held it".to_string()),
            Err(e) if e.message.contains("another Weftcheck process") => {
                drop(a);
                let mut c = PgDestination::connect(&sp.destination).map_err(|e| e.message)?;
                c.lock()
                    .map_err(|e| format!("the lock was not released with its session: {}", e.message))?;
                Ok("excludes a second process; released with the session".into())
            }
            Err(e) => Err(format!("second lock: {}", e.message)),
        }
    })();
    findings.push(("run lock (advisory)", lock));

    // Snapshot reads: a row inserted after begin_snapshot is not seen.
    let snapshot = (|| {
        let mut src = PgSource::connect(&sp.source).map_err(|e| e.message)?;
        let (s, d) = (
            src.discover().map_err(|e| e.message)?,
            src.discover().map_err(|e| e.message)?,
        );
        let plan = plan::compile(&sp, &s, &d).map_err(|e| e.message)?;
        let t = plan
            .targets
            .iter()
            .find(|t| t.name == "orders")
            .ok_or("no orders target")?;
        let count = |src: &mut PgSource| -> Result<usize, String> {
            let mut n = 0;
            src.scan(t, None, None, &mut |_| {
                n += 1;
                Ok(())
            })
            .map_err(|e| e.message)?;
            Ok(n)
        };
        src.begin_snapshot().map_err(|e| e.message)?;
        let before = count(&mut src)?;
        yb.client("eval_types")
            .batch_execute("INSERT INTO orders VALUES (13, 2, 1.00, '2024-04-01', 'new')")
            .map_err(|e| e.to_string())?;
        let during = count(&mut src)?;
        src.end_snapshot().map_err(|e| e.message)?;
        yb.client("eval_types")
            .batch_execute("DELETE FROM orders WHERE id = 13")
            .map_err(|e| e.to_string())?;
        if before == during {
            Ok(format!("{before} rows before and during a concurrent insert"))
        } else {
            Err(format!("{before} rows before, {during} after a concurrent insert"))
        }
    })();
    findings.push(("snapshot reads", snapshot));

    // Observation, not a check: the plan of one key-range page, as verification reads one per batch. YSQL shards a
    // primary key by hash unless it is declared ASC/DESC; a hash key cannot serve a range.
    let mut c = yb.client("eval_types");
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

    // PostgreSQL ↔ YugabyteDB, when a PostgreSQL server is configured.
    if let Some(pg) = PgCluster::start() {
        pg.create_database("eval_src");
        pg.exec("eval_src", &format!("{DDL}{ROWS}"));
        yb.create_database("eval_from_pg");
        yb.client("eval_from_pg").batch_execute(DDL).unwrap();
        findings.push((
            "postgres → yugabytedb",
            workflow(&spec(&pg.url("eval_src"), &yb.url("eval_from_pg")), || {
                yb.client("eval_from_pg")
                    .batch_execute("UPDATE orders SET status = 'x' WHERE id = 10")
                    .unwrap()
            }),
        ));
        pg.create_database("eval_to_pg");
        pg.exec("eval_to_pg", DDL);
        findings.push((
            "yugabytedb → postgres",
            workflow(&spec(&yb.url("eval_types"), &pg.url("eval_to_pg")), || {
                pg.exec("eval_to_pg", "UPDATE orders SET status = 'x' WHERE id = 10")
            }),
        ));
    }

    for (what, r) in &findings {
        match r {
            Ok(m) => eprintln!("finding: {what}: ok — {m}"),
            Err(m) => eprintln!("finding: {what}: FAILED — {m}"),
        }
    }
    let failed: Vec<&str> = findings.iter().filter(|(_, r)| r.is_err()).map(|(w, _)| *w).collect();
    assert!(failed.is_empty(), "YugabyteDB checks failed: {failed:?}");
}
