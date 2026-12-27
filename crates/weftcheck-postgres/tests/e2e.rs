//! End-to-end tests against a real, throwaway PostgreSQL cluster (no mocks): compile, run, verify, tamper, drift,
//! crash and resume. Skipped with a notice when PostgreSQL binaries are unavailable, unless WEFTCHECK_REQUIRE_PG=1.

use serde_json::Value as Json;
use weftcheck_core::adapter::{BatchRecord, Destination, EventRecord, Reject, RowSink, RunRecord, Source};
use weftcheck_core::events::NullSink;
use weftcheck_core::model::{Dataset, Value};
use weftcheck_core::plan::{self, Plan, TargetPlan};
use weftcheck_core::spec::{self, Spec};
use weftcheck_core::verify::{self, Status};
use weftcheck_core::{ErrorKind, Result, run};
use weftcheck_postgres::{PgDestination, PgSource};
use weftcheck_testkit::PgCluster;

const SOURCE_DDL: &str = r#"
CREATE TYPE order_status AS ENUM ('new', 'paid', 'shipped');
CREATE TABLE users (
    id int PRIMARY KEY, email text NOT NULL, name text, password_hash text, deleted_at timestamptz);
CREATE TABLE orders (
    id bigint PRIMARY KEY, user_id int REFERENCES users, total numeric(12,2) NOT NULL, placed timestamp NOT NULL,
    status order_status NOT NULL, meta jsonb, tags text[]);
CREATE TABLE kinds (
    id int PRIMARY KEY, b bool, i2 int2, f4 real, f8 float8, n numeric, d date, t time, ts timestamp, tz timestamptz,
    u uuid, j json, jb jsonb, by bytea, c char(5), iv interval);
INSERT INTO users SELECT g, 'User' || g || '@Example.com ', CASE WHEN g % 7 = 0 THEN NULL ELSE 'Name ' || g END, 'secret',
    CASE WHEN g % 50 = 0 THEN now() END FROM generate_series(1, 2300) g;
-- Text COPY's format would interpret if it were not escaped.
UPDATE users SET name = E'tab\there\nline\r\\back \\N \\.' WHERE id = 3;
INSERT INTO orders SELECT g, CASE WHEN g % 11 = 0 OR (1 + (g * 7) % 2300) % 50 = 0 THEN NULL ELSE 1 + (g * 7) % 2300 END, (g * 13 % 100000) / 100.0,
    timestamp '2024-01-01' + g * interval '37 minutes', (ARRAY['new','paid','shipped'])[1 + g % 3]::order_status,
    jsonb_build_object('n', g, 'k', 'v' || g), ARRAY['a', 'b' || g] FROM generate_series(1, 3100) g;
INSERT INTO kinds VALUES
 (1, true, -32768, 0.1, 1e300, 123456789012345678901234567890.123456789, '0044-03-15 BC', '24:00:00',
  '2024-02-29 23:59:59.999999', '1999-12-31 23:00:00-05', 'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11',
  '{"b": 1, "a": [1.50, null]}', '{"z": {"y": "ü"}}', '\x00ff', 'ab', '1 day 02:00:00'),
 (2, false, 32767, 'NaN', '-Infinity', 'NaN', 'infinity', '00:00:00', '-infinity', 'infinity', NULL, NULL, 'null', '\x', 'abcde', NULL),
 (3, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
"#;

const DEST_DDL: &str = r#"
CREATE TABLE customers (
    id uuid PRIMARY KEY, legacy_id bigint NOT NULL, email varchar(320) NOT NULL, name text,
    created timestamptz NOT NULL DEFAULT now());
CREATE TABLE orders (
    id bigint PRIMARY KEY, customer_id uuid REFERENCES customers, total numeric(12,2) NOT NULL,
    placed_at timestamptz NOT NULL, status text NOT NULL, meta jsonb, tags text);
CREATE TABLE kinds (
    id int PRIMARY KEY, b bool, i2 int2, f4 real, f8 float8, n numeric, d date, t time, ts timestamp, tz timestamptz,
    u uuid, j json, jb jsonb, by bytea, c char(5), iv interval);
"#;

fn spec_text(pg: &PgCluster, batch: usize) -> String {
    format!(
        r#"
version = 1
[source]
engine = "postgres"
url = "{src}"
[destination]
engine = "postgres"
url = "{dst}"
[run]
batch_size = {batch}

[[target]]
table = "customers"
from = "users"
filter = "deleted_at is null"
ignore = ["password_hash"]
[target.columns]
id = "uuid('00000000-0000-0000-0000-' || substr('000000000000' || text(id), length(text(id)) + 1, 12))"
legacy_id = "id"
email = "lower(trim(email))"
name = "name"

[[target]]
table = "orders"
from = "orders"
[target.columns]
id = "id"
customer_id = "ref('customers', user_id)"
total = "total"
placed_at = "assume_utc(placed)"
status = "status"
meta = "meta"
tags = "text(tags)"

[[target]]
table = "kinds"
from = "kinds"
[target.columns]
id = "id"
b = "b"
i2 = "i2"
f4 = "f4"
f8 = "f8"
n = "n"
d = "d"
t = "t"
ts = "ts"
tz = "tz"
u = "u"
j = "j"
jb = "jb"
by = "by"
c = "c"
iv = "text(iv)"

[[invariant]]
name = "order revenue preserved"
source = "SELECT sum(total) FROM orders"
destination = "SELECT sum(total) FROM orders"

[[invariant]]
name = "every live user migrated"
source = "SELECT count(*) FROM users WHERE deleted_at IS NULL"
destination = "SELECT count(*) FROM customers"
"#,
        src = pg.url("src"),
        dst = pg.url("dst")
    )
}

struct Env {
    pg: PgCluster,
    spec: Spec,
}

fn setup(batch: usize) -> Option<Env> {
    let pg = PgCluster::start()?;
    pg.create_database("src");
    pg.create_database("dst");
    pg.exec("src", SOURCE_DDL);
    pg.exec("dst", DEST_DDL);
    let spec = spec::parse(&spec_text(&pg, batch), None).expect("spec");
    Some(Env { pg, spec })
}

fn connect(env: &Env) -> (PgSource, PgDestination, Dataset, Dataset) {
    let mut src = PgSource::connect(&env.spec.source).expect("source");
    let mut dst = PgDestination::connect(&env.spec.destination).expect("destination");
    let (s, d) = (
        src.discover().expect("discover source"),
        dst.discover().expect("discover destination"),
    );
    (src, dst, s, d)
}

fn compile(env: &Env, s: &Dataset, d: &Dataset) -> Plan {
    plan::compile(&env.spec, s, d).unwrap_or_else(|e| panic!("{e}\n{:#?}", e.diagnostics))
}

fn verify_now(env: &Env) -> (Status, Json) {
    let (mut src, mut dst, s, d) = connect(env);
    let plan = compile(env, &s, &d);
    let v = verify::verify(&env.spec, &plan, None, &mut src, &mut dst, &mut NullSink).expect("verify runs");
    (v.status, v.report)
}

fn target<'a>(report: &'a Json, name: &str) -> &'a Json {
    report["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .unwrap()
}

#[test]
fn copies_and_verifies_a_real_migration() {
    let Some(env) = setup(500) else { return };
    let (mut src, mut dst, s, d) = connect(&env);
    let plan = compile(&env, &s, &d);
    // Parents first: customers before orders.
    let names: Vec<&str> = plan.order.iter().map(|&i| plan.targets[i].name.as_str()).collect();
    assert!(names.iter().position(|n| *n == "customers") < names.iter().position(|n| *n == "orders"));

    let report = run::run(&env.spec, &plan, &mut src, &mut dst, &mut NullSink).expect("run");
    let by = |n: &str| report.targets.iter().find(|t| t.name == n).unwrap().clone();
    assert_eq!(
        (by("customers").read, by("customers").written, by("customers").filtered),
        (2300, 2254, 46)
    );
    assert_eq!(by("customers").batches, 5);
    assert_eq!((by("orders").read, by("orders").written), (3100, 3100));
    assert_eq!(by("kinds").written, 3);

    // Spot-check the destination with PostgreSQL itself.
    let pg = &env.pg;
    assert_eq!(
        pg.scalar_i64("dst", "SELECT count(*) FROM customers WHERE email <> lower(email)"),
        0
    );
    assert_eq!(
        pg.scalar_i64(
            "dst",
            "SELECT count(*) FROM orders o JOIN customers c ON c.id = o.customer_id"
        ),
        pg.scalar_i64(
            "src",
            "SELECT count(*) FROM orders o JOIN users u ON u.id = o.user_id AND u.deleted_at IS NULL"
        )
    );
    assert_eq!(
        pg.client("dst").query_one("SELECT n::text || '|' || d::text || '|' || f4::text || '|' || c || '|' || iv::text FROM kinds WHERE id = 1", &[]).unwrap().get::<_, String>(0),
        "123456789012345678901234567890.123456789|0044-03-15 BC|0.1|ab|1 day 02:00:00"
    );
    // The ledger holds one batch row per committed batch and no secrets.
    assert_eq!(
        pg.scalar_i64("dst", "SELECT count(*) FROM weftcheck.batches"),
        report.targets.iter().map(|t| t.batches).sum::<i64>()
    );
    assert_eq!(pg.scalar_i64("dst", "SELECT count(*) FROM weftcheck.runs WHERE spec_text LIKE '%password%' AND spec_text NOT LIKE '%password_hash%'"), 0);
    drop((src, dst));

    let (status, rep) = verify_now(&env);
    assert_eq!(status, Status::Passed, "{rep:#}");
    assert_eq!(target(&rep, "orders")["expected_rows"], 3100);
    assert!(
        rep["relationships"][0]["status"] == "passed"
            && rep["invariants"]
                .as_array()
                .unwrap()
                .iter()
                .all(|i| i["status"] == "passed"),
        "{rep:#}"
    );

    // Running again does not duplicate anything: the destination is no longer empty.
    let (mut src, mut dst, s, d) = connect(&env);
    let plan = compile(&env, &s, &d);
    let e = run::run(&env.spec, &plan, &mut src, &mut dst, &mut NullSink).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Precondition, "{e}");
}

#[test]
fn verification_finds_and_classifies_destination_defects() {
    let Some(env) = setup(1000) else { return };
    let (mut src, mut dst, s, d) = connect(&env);
    let plan = compile(&env, &s, &d);
    run::run(&env.spec, &plan, &mut src, &mut dst, &mut NullSink).expect("run");
    drop((src, dst));

    // Seeded faults: a changed value, a missing row, an extra row, a dangling reference.
    env.pg.exec(
        "dst",
        "UPDATE customers SET email = 'x@example.com' WHERE legacy_id = 5;
         DELETE FROM orders WHERE id = 10;
         INSERT INTO customers (id, legacy_id, email) VALUES ('00000000-0000-0000-0000-999999999999', 999999, 'ghost@example.com');
         ALTER TABLE orders DROP CONSTRAINT orders_customer_id_fkey;
         UPDATE orders SET customer_id = '00000000-0000-0000-0000-888888888888' WHERE id = 20;",
    );
    let (status, rep) = verify_now(&env);
    assert_eq!(status, Status::Failed);
    let c = target(&rep, "customers");
    assert_eq!(c["status"], "failed");
    assert_eq!(
        c["discrepancies"]["changed"][0]["columns"],
        serde_json::json!(["email"]),
        "{c:#}"
    );
    assert_eq!(c["discrepancies"]["changed"][0]["source_key"], serde_json::json!(["5"]));
    assert_eq!(
        c["discrepancies"]["extra"][0]["key"],
        serde_json::json!(["00000000-0000-0000-0000-999999999999"])
    );
    let o = target(&rep, "orders");
    assert_eq!(
        o["discrepancies"]["missing"][0]["source_key"],
        serde_json::json!(["10"]),
        "{o:#}"
    );
    assert_eq!(
        o["discrepancies"]["changed"][0]["columns"],
        serde_json::json!(["customer_id"])
    );
    assert_eq!(rep["relationships"][0]["dangling"], 1);
    // The report never contains column values of changed rows.
    assert!(!rep.to_string().contains("x@example.com"));
    // The failed verification is recorded in the ledger.
    assert_eq!(
        env.pg.scalar_i64(
            "dst",
            "SELECT count(*) FROM weftcheck.verifications WHERE outcome = 'failed'"
        ),
        1
    );
}

#[test]
fn source_changes_after_the_copy_are_drift_not_defects() {
    let Some(env) = setup(1000) else { return };
    let (mut src, mut dst, s, d) = connect(&env);
    let plan = compile(&env, &s, &d);
    run::run(&env.spec, &plan, &mut src, &mut dst, &mut NullSink).expect("run");
    drop((src, dst));
    env.pg.exec("src", "UPDATE users SET name = 'renamed' WHERE id = 1500; INSERT INTO users VALUES (5000, 'new@x', NULL, NULL, NULL);");
    let (status, rep) = verify_now(&env);
    // The user-count invariant really fails (the source has one more live user); the content check of customers is
    // not established rather than failed, because the differences are explained by the source changing.
    assert_eq!(status, Status::Failed, "{rep:#}");
    let inv = |n: &str| {
        rep["invariants"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == n)
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(inv("every live user migrated"), "failed");
    assert_eq!(inv("order revenue preserved"), "passed");
    let c = target(&rep, "customers");
    assert_eq!(c["status"], "not_established", "{c:#}");
    assert_eq!(c["source_drift"].as_array().unwrap().len(), 1, "{c:#}");
    assert_eq!(c["source_drift"][0]["seq"], 2);
    assert_eq!(c["source_rows_added_after_copy"], 1);
    assert_eq!(target(&rep, "orders")["status"], "passed");
}

/// Delegates to the real destination, but at the n-th batch write either crashes the PostgreSQL server or, with
/// `thief`, fails that write as a lost connection and lets that other destination take the run lock while the run
/// reconnects.
struct CrashBefore<'a> {
    inner: PgDestination,
    pg: &'a PgCluster,
    writes: usize,
    crash_at: usize,
    thief: Option<PgDestination>,
}

impl Destination for CrashBefore<'_> {
    fn write_batch(&mut self, t: &TargetPlan, rows: &[Vec<Value>], rejects: &[Reject], b: &BatchRecord) -> Result<()> {
        self.writes += 1;
        if self.writes == self.crash_at {
            if self.thief.is_some() {
                return Err(weftcheck_core::Error::connection("simulated lost connection"));
            }
            self.pg.crash();
        }
        self.inner.write_batch(t, rows, rejects, b)
    }
    fn discover(&mut self) -> Result<Dataset> {
        self.inner.discover()
    }
    fn lock(&mut self) -> Result<()> {
        self.inner.lock()
    }
    fn ensure_ledger(&mut self) -> Result<()> {
        self.inner.ensure_ledger()
    }
    fn runs(&mut self) -> Result<Vec<RunRecord>> {
        self.inner.runs()
    }
    fn events(&mut self, run_id: &str) -> Result<Vec<EventRecord>> {
        self.inner.events(run_id)
    }
    fn batches(&mut self, run_id: &str, target: &str) -> Result<Vec<BatchRecord>> {
        self.inner.batches(run_id, target)
    }
    fn rejected_keys(&mut self, run_id: &str, target: &str) -> Result<Vec<Vec<String>>> {
        self.inner.rejected_keys(run_id, target)
    }
    fn create_run(&mut self, r: &RunRecord) -> Result<()> {
        self.inner.create_run(r)
    }
    fn append_event(&mut self, e: &EventRecord) -> Result<()> {
        self.inner.append_event(e)
    }
    fn append_verification(&mut self, run_id: &str, outcome: &str, report_json: &str) -> Result<()> {
        self.inner.append_verification(run_id, outcome, report_json)
    }
    fn is_empty(&mut self, table: &str) -> Result<bool> {
        self.inner.is_empty(table)
    }
    fn begin_snapshot(&mut self) -> Result<()> {
        self.inner.begin_snapshot()
    }
    fn end_snapshot(&mut self) -> Result<()> {
        self.inner.end_snapshot()
    }
    fn scan(&mut self, t: &TargetPlan, sink: RowSink) -> Result<()> {
        self.inner.scan(t, sink)
    }
    fn dangling(&mut self, c: &TargetPlan, cc: &[String], p: &TargetPlan, pc: &[String]) -> Result<u64> {
        self.inner.dangling(c, cc, p, pc)
    }
    fn query_scalar(&mut self, sql: &str) -> Result<Value> {
        self.inner.query_scalar(sql)
    }
    fn reconnect(&mut self) -> Result<()> {
        self.inner.reconnect()?;
        if let Some(thief) = self.thief.as_mut() {
            // The old session is gone, so its lock is free: another process takes it before this run can.
            thief.lock()?;
        }
        Ok(())
    }
}

#[test]
fn a_server_crash_mid_run_resumes_without_duplicates_or_gaps() {
    let Some(env) = setup(400) else { return };
    let (mut src, dst, s, d) = connect(&env);
    let plan = compile(&env, &s, &d);
    let mut crashing = CrashBefore {
        inner: dst,
        pg: &env.pg,
        writes: 0,
        crash_at: 8,
        thief: None,
    };
    let e = run::run(&env.spec, &plan, &mut src, &mut crashing, &mut NullSink).unwrap_err();
    assert!(
        e.kind.is_transient(),
        "the run stops on the lost connection after its retries: {e}"
    );
    drop((src, crashing));

    env.pg.restart();
    let committed = env.pg.scalar_i64("dst", "SELECT count(*) FROM weftcheck.batches");
    assert_eq!(
        committed, 7,
        "batches before the crash are committed, the crashed one is not"
    );
    let (mut src, mut dst, s, d) = connect(&env);
    let plan = compile(&env, &s, &d);
    let report = run::run(&env.spec, &plan, &mut src, &mut dst, &mut NullSink).expect("resume");
    assert!(report.resumed);
    assert_eq!(report.targets.iter().map(|t| t.written).sum::<i64>(), 2254 + 3100 + 3);
    assert_eq!(env.pg.scalar_i64("dst", "SELECT count(*) FROM customers"), 2254);
    assert_eq!(env.pg.scalar_i64("dst", "SELECT count(*) FROM orders"), 3100);
    drop((src, dst));
    let (status, rep) = verify_now(&env);
    assert_eq!(status, Status::Passed, "{rep:#}");
}

#[test]
fn a_run_that_loses_its_lock_while_reconnecting_stops() {
    let Some(env) = setup(400) else { return };
    let (mut src, dst, s, d) = connect(&env);
    let plan = compile(&env, &s, &d);
    let mut faulty = CrashBefore {
        inner: dst,
        pg: &env.pg,
        writes: 0,
        crash_at: 3,
        thief: Some(PgDestination::connect(&env.spec.destination).unwrap()),
    };
    let e = run::run(&env.spec, &plan, &mut src, &mut faulty, &mut NullSink)
        .expect_err("the run must not go on without its lock");
    assert_eq!(e.kind, ErrorKind::Precondition, "{e}");
    assert!(e.message.contains("another Weftcheck process"), "{e}");
    assert_eq!(faulty.writes, 3, "no batch is written after the lock was lost");
}

#[test]
fn only_one_run_at_a_time() {
    let Some(env) = setup(1000) else { return };
    let mut a = PgDestination::connect(&env.spec.destination).unwrap();
    let mut b = PgDestination::connect(&env.spec.destination).unwrap();
    a.lock().unwrap();
    assert_eq!(b.lock().unwrap_err().kind, ErrorKind::Precondition);
    drop(a);
    // Released when the holder's session ends.
    std::thread::sleep(std::time::Duration::from_millis(200));
    b.lock().unwrap();
}

/// weftcheck-server lets an Operator choose the schema and ledger schema names. Quotes, semicolons and comment
/// markers in them stay inside one identifier: they cannot end the statement they are used in.
#[test]
fn schema_names_cannot_end_a_statement() {
    let Some(mut env) = setup(1000) else { return };
    let ledger = "w\"; DROP TABLE customers; --";
    env.spec.destination.ledger_schema = ledger.into();
    env.spec.source.schema = "s\"; DROP TABLE users; --".into();
    let mut src = PgSource::connect(&env.spec.source).expect("source");
    assert!(src.discover().expect("discover").tables.is_empty());
    let mut dst = PgDestination::connect(&env.spec.destination).expect("destination");
    dst.lock().expect("lock");
    dst.ensure_ledger().expect("ledger");
    assert!(dst.runs().expect("runs").is_empty());
    drop((src, dst));
    let named = format!(
        "SELECT count(*) FROM pg_namespace WHERE nspname = '{}'",
        ledger.replace('\'', "''")
    );
    assert_eq!(env.pg.scalar_i64("dst", &named), 1);
    assert_eq!(
        env.pg
            .scalar_i64("dst", "SELECT count(*) FROM pg_tables WHERE tablename = 'customers'"),
        1
    );
    assert_eq!(
        env.pg
            .scalar_i64("src", "SELECT count(*) FROM pg_tables WHERE tablename = 'users'"),
        1
    );
}

#[test]
fn a_changed_spec_does_not_resume_an_incomplete_run() {
    let Some(env) = setup(400) else { return };
    let (mut src, dst, s, d) = connect(&env);
    let plan = compile(&env, &s, &d);
    let mut crashing = CrashBefore {
        inner: dst,
        pg: &env.pg,
        writes: 0,
        crash_at: 2,
        thief: None,
    };
    assert!(run::run(&env.spec, &plan, &mut src, &mut crashing, &mut NullSink).is_err());
    drop((src, crashing));
    env.pg.restart();

    let changed = spec::parse(
        &spec_text(&env.pg, 400).replace("lower(trim(email))", "trim(email)"),
        None,
    )
    .unwrap();
    let (mut src, mut dst, s, d) = connect(&env);
    let plan2 = plan::compile(&changed, &s, &d).unwrap();
    let e = run::run(&changed, &plan2, &mut src, &mut dst, &mut NullSink).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Precondition);
    assert!(e.message.contains("different specification"), "{e}");
    assert!(
        e.message.contains("- email = \"lower(trim(email))\"") && e.message.contains("+ email = \"trim(email)\""),
        "{e}"
    );
}

#[test]
fn pages_read_nulls_as_nulls() {
    let Some(env) = setup(1000) else { return };
    let (mut src, _dst, s, d) = connect(&env);
    let plan = compile(&env, &s, &d);
    let kinds = plan.targets.iter().find(|t| t.name == "kinds").unwrap();
    let rows = src.page(kinds, None, 10).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[2].iter().filter(|v| !v.is_null()).count(),
        1,
        "row 3 is all NULL except its key"
    );
}

#[test]
fn a_value_a_lower_precision_timestamp_column_would_round_is_a_row_error() {
    // 1.x wrote it and left the rounding to verification; 2.0 models timestamp(p) and refuses the value.
    let Some(pg) = PgCluster::start() else { return };
    pg.create_database("src");
    pg.create_database("dst");
    pg.exec(
        "src",
        "CREATE TABLE ev (id int PRIMARY KEY, at timestamp NOT NULL);
         INSERT INTO ev VALUES (1, '2024-01-01 10:00:00.123'), (2, '2024-01-01 10:00:00.123456')",
    );
    pg.exec("dst", "CREATE TABLE ev (id int PRIMARY KEY, at timestamp(3) NOT NULL)");
    let text = format!(
        "version = 1\n[source]\nengine = \"postgres\"\nurl = \"{}\"\n[destination]\nengine = \"postgres\"\nurl = \"{}\"\n\
         [run]\non_row_error = \"reject\"\n[[target]]\ntable = \"ev\"\nfrom = \"ev\"\n[target.columns]\nid = \"id\"\nat = \"at\"\n",
        pg.url("src"),
        pg.url("dst")
    );
    let env = Env {
        spec: spec::parse(&text, None).unwrap(),
        pg,
    };
    let (mut src, mut dst, s, d) = connect(&env);
    let plan = compile(&env, &s, &d);
    assert_eq!(plan.targets[0].dest.column("at").unwrap().fraction_digits, Some(3));
    let r = run::run(&env.spec, &plan, &mut src, &mut dst, &mut NullSink).expect("run");
    assert_eq!((r.targets[0].written, r.targets[0].rejected), (1, 1));
    assert_eq!(dst.rejected_keys(&r.run_id, "ev").unwrap(), vec![vec!["2".to_string()]]);
    drop((src, dst));
    let (status, rep) = verify_now(&env);
    assert_eq!(status, Status::Passed, "{rep:#}");
}
