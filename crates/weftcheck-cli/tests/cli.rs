//! The `weftcheck` binary end to end, against a real PostgreSQL cluster and real SQLite files: exit codes,
//! diagnostics, reports, redaction, and crash injection by aborting the process (feature `failpoints`).

use serde_json::Value as Json;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use weftcheck_testkit::PgCluster;

const SECRET: &str = "sentinel-Secret-7f3a9";

const SOURCE: &str = r#"
CREATE TABLE accounts (id int PRIMARY KEY, email text NOT NULL, active bool NOT NULL, balance numeric(12,2) NOT NULL,
    score float8, opened date NOT NULL, seen timestamptz, token uuid NOT NULL, prefs jsonb);
CREATE TABLE notes (id bigint PRIMARY KEY, account_id int NOT NULL REFERENCES accounts, body text NOT NULL);
INSERT INTO accounts SELECT g, 'a' || g || '@x.org', g % 2 = 0, g * 1.25, CASE WHEN g % 5 = 0 THEN NULL ELSE g / 3.0 END,
    date '2020-01-01' + g, timestamptz '2024-01-01 00:00:00+00' + g * interval '1 hour',
    ('00000000-0000-4000-8000-' || lpad(g::text, 12, '0'))::uuid, jsonb_build_object('g', g) FROM generate_series(1, 1200) g;
INSERT INTO notes SELECT g, 1 + g % 1200, 'note ' || g FROM generate_series(1, 2500) g;
"#;

const PG_DEST: &str = r#"
CREATE TABLE accounts (id int PRIMARY KEY, email text NOT NULL, active bool NOT NULL, balance numeric(12,2) NOT NULL,
    score float8, opened date NOT NULL, seen timestamptz, token uuid NOT NULL, prefs jsonb);
CREATE TABLE notes (id bigint PRIMARY KEY, account_id int NOT NULL REFERENCES accounts, body text NOT NULL);
"#;

const SQLITE_DEST: &str = r#"
CREATE TABLE accounts (id INTEGER PRIMARY KEY, email TEXT NOT NULL, active INTEGER NOT NULL, balance TEXT NOT NULL,
    score REAL, opened TEXT NOT NULL, seen TEXT, token BLOB NOT NULL, prefs TEXT) STRICT;
CREATE TABLE notes (id INTEGER PRIMARY KEY, account_id INTEGER NOT NULL REFERENCES accounts, body TEXT NOT NULL) STRICT;
"#;

/// The same mapping for both destinations: no engine-specific constructs (hypothesis H, evidence E4).
const TARGETS: &str = r#"
[[target]]
table = "accounts"
from = "accounts"
[target.columns]
id = "id"
email = "upper(email)"
active = "active"
balance = "balance"
score = "score"
opened = "opened"
seen = "seen"
token = "token"
prefs = "prefs"

[[target]]
table = "notes"
from = "notes"
[target.columns]
id = "id"
account_id = "account_id"
body = "body"

[[invariant]]
name = "balances preserved"
source = "SELECT sum(balance) FROM accounts"
destination = "SELECT sum(CAST(balance AS numeric)) FROM accounts"
"#;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_weftcheck")
}

fn weft(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut c = Command::new(bin());
    c.args(args)
        .env("WEFT_SRC_PW", SECRET)
        .env_remove("WEFTCHECK_FAILPOINT");
    for (k, v) in envs {
        c.env(k, v);
    }
    c.output().expect("run weftcheck")
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn pg_spec(pg: &PgCluster, batch: usize, extra: &str) -> String {
    format!(
        "version = 1\n[source]\nengine = \"postgres\"\nurl = \"{}\"\npassword_env = \"WEFT_SRC_PW\"\n\
         [destination]\nengine = \"postgres\"\nurl = \"{}\"\n[run]\nbatch_size = {batch}\n{extra}{TARGETS}",
        pg.url("src"),
        pg.url("dst")
    )
}

fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    p
}

fn setup() -> Option<PgCluster> {
    let pg = PgCluster::start()?;
    pg.create_database("src");
    pg.create_database("dst");
    pg.exec("src", SOURCE);
    pg.exec("dst", PG_DEST);
    Some(pg)
}

#[test]
fn postgres_to_postgres_through_the_cli() {
    let Some(pg) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let spec = write(dir.path(), "spec.toml", &pg_spec(&pg, 500, ""));
    let s = spec.to_str().unwrap();
    let report = dir.path().join("report.json");

    let o = weft(&["check", s], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    let o = weft(&["plan", s, "--json"], &[]);
    let plan: Json = serde_json::from_slice(&o.stdout).expect("plan JSON");
    assert_eq!(plan["targets"][0]["name"], "accounts");
    assert_eq!(plan["relationships"][0]["child"], "notes");

    let o = weft(&["--log", "json", "run", s, "--report", report.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    let r: Json = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    assert_eq!(r["outcome"], "passed", "{r:#}");
    assert_eq!(r["format"], "weftcheck.verification/v1");
    // Every stderr line is a JSON event.
    for line in String::from_utf8_lossy(&o.stderr).lines() {
        serde_json::from_str::<Json>(line).unwrap_or_else(|_| panic!("not JSON: {line}"));
    }
    let all_output = text(&o);

    // Refused: the destination is no longer empty.
    let o = weft(&["run", s], &[]);
    assert_eq!(code(&o), 2, "{}", text(&o));

    // A defect in the destination: verify fails with exit code 1 and names the column.
    pg.exec("dst", "UPDATE notes SET body = 'tampered' WHERE id = 77");
    let o = weft(&["verify", s], &[]);
    assert_eq!(code(&o), 1, "{}", text(&o));
    assert!(
        text(&o).contains("changed: key [\"77\"] columns [\"body\"]"),
        "{}",
        text(&o)
    );

    let o = weft(&["history", s, "--json"], &[]);
    let h: Json = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(h["runs"][0]["status"], "completed");
    assert_eq!(h["runs"][0]["last_verification"], "failed");
    let run_id = h["runs"][0]["run_id"].as_str().unwrap().to_string();
    let o = weft(&["abandon", s, "--run", &run_id], &[]);
    assert_eq!(code(&o), 2, "a completed run cannot be abandoned: {}", text(&o));

    // The password variable's value never appears in any output, report or ledger row.
    for out in [all_output, std::fs::read_to_string(&report).unwrap()] {
        assert!(!out.contains(SECRET));
    }
    let ledger: String = pg
        .client("dst")
        .query_one(
            "SELECT string_agg(t::text, '') FROM (SELECT r::text AS t FROM weftcheck.runs r UNION ALL SELECT e::text FROM weftcheck.run_events e \
             UNION ALL SELECT v::text FROM weftcheck.verifications v) x",
            &[],
        )
        .unwrap()
        .get(0);
    assert!(!ledger.contains(SECRET));
    assert!(
        ledger.contains("WEFT_SRC_PW"),
        "the spec names the variable, which is fine"
    );
}

#[test]
fn spec_errors_are_reported_together_with_locations() {
    let Some(pg) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let bad = pg_spec(&pg, 500, "")
        .replace("email = \"upper(email)\"", "email = \"upper(emial)\"")
        .replace("body = \"body\"", "body = \"body || 1\"");
    let spec = write(dir.path(), "bad.toml", &bad);
    let o = weft(&["check", spec.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 2);
    let err = String::from_utf8_lossy(&o.stderr);
    let line = bad.lines().position(|l| l.contains("upper(emial)")).unwrap() + 1;
    assert!(err.contains(&format!("bad.toml:{line}:16: error[E105]")), "{err}");
    assert!(err.contains("did you mean `email`?"), "{err}");
    assert!(err.contains("|| concatenates Text"), "{err}");
    assert!(err.contains("the specification has 2 error(s)"), "{err}");
}

fn sqlite_spec(pg: &PgCluster, db: &Path) -> String {
    format!(
        "version = 1\n[source]\nengine = \"postgres\"\nurl = \"{}\"\n[destination]\nengine = \"sqlite\"\npath = \"{}\"\n\
         [run]\nbatch_size = 700\n{TARGETS}",
        pg.url("src"),
        db.display().to_string().replace('\\', "/")
    )
    .replace("SELECT sum(CAST(balance AS numeric)) FROM accounts", "SELECT sum(CAST(balance AS REAL)) FROM accounts")
}

#[test]
fn postgres_to_sqlite_strict_with_the_same_mapping() {
    let Some(pg) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("dest.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(SQLITE_DEST)
        .unwrap();
    let spec = write(dir.path(), "sqlite.toml", &sqlite_spec(&pg, &db));
    let s = spec.to_str().unwrap();

    let o = weft(&["run", s, "--json"], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    let r: Json = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(r["outcome"], "passed", "{r:#}");

    // Values are stored in their canonical forms, and SQLite returns them unchanged.
    let c = rusqlite::Connection::open(&db).unwrap();
    let (bal, opened, seen, active, token): (String, String, String, i64, Vec<u8>) = c
        .query_row(
            "SELECT balance, opened, seen, active, token FROM accounts WHERE id = 3",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(
        (bal.as_str(), opened.as_str(), seen.as_str(), active),
        ("3.75", "2020-01-04", "2024-01-01T03:00:00Z", 0)
    );
    assert_eq!(token.len(), 16);

    // Tampering is found on SQLite too.
    c.execute("UPDATE accounts SET score = score + 1e-9 WHERE id = 9", [])
        .unwrap();
    drop(c);
    let o = weft(&["verify", s], &[]);
    assert_eq!(code(&o), 1, "{}", text(&o));
    assert!(text(&o).contains("columns [\"score\"]"), "{}", text(&o));
}

#[test]
fn a_non_strict_sqlite_table_is_refused() {
    let Some(pg) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("loose.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(&SQLITE_DEST.replace(") STRICT;", ");"))
        .unwrap();
    let spec = write(dir.path(), "loose.toml", &sqlite_spec(&pg, &db));
    let o = weft(&["check", spec.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 2);
    assert!(text(&o).contains("E119"), "{}", text(&o));
}

/// Kills the process at a failpoint, then resumes and verifies. Requires `--features failpoints`.
#[cfg(feature = "failpoints")]
#[test]
fn a_process_crash_at_every_failpoint_resumes_exactly() {
    let Some(pg) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let spec = write(dir.path(), "spec.toml", &pg_spec(&pg, 300, ""));
    let s = spec.to_str().unwrap();
    for point in [
        "before_write_batch",
        "after_write_batch",
        "before_write_batch",
        "after_write_batch",
    ] {
        let o = weft(&["--quiet", "run", s, "--no-verify"], &[("WEFTCHECK_FAILPOINT", point)]);
        assert!(
            !o.status.success() && ![0, 1, 2, 3].contains(&code(&o)),
            "{point}: expected an abort, got {}",
            text(&o)
        );
        assert!(String::from_utf8_lossy(&o.stderr).contains(&format!("failpoint {point} reached")));
    }
    let batches = pg.scalar_i64("dst", "SELECT count(*) FROM weftcheck.batches");
    assert_eq!(
        batches, 2,
        "aborts after a commit keep the batch; aborts before it do not"
    );
    let o = weft(&["run", s], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    assert!(text(&o).contains("resumed and completed"), "{}", text(&o));
    assert_eq!(pg.scalar_i64("dst", "SELECT count(*) FROM accounts"), 1200);
    assert_eq!(pg.scalar_i64("dst", "SELECT count(*) FROM notes"), 2500);
}

#[test]
fn password_authentication_with_a_select_only_source_role_never_leaks_the_password() {
    // The test cluster trusts local connections; this role is required to authenticate with SCRAM, so the password
    // really travels and every place it could leak to is checked.
    let Some(pg) = setup() else { return };
    pg.exec(
        "src",
        &format!("CREATE ROLE weft_reader LOGIN PASSWORD '{SECRET}'; GRANT SELECT ON accounts, notes TO weft_reader"),
    );
    let hba = pg.data_dir().join("pg_hba.conf");
    let rules = std::fs::read_to_string(&hba).unwrap();
    std::fs::write(
        &hba,
        format!("host all weft_reader 127.0.0.1/32 scram-sha-256\n{rules}"),
    )
    .unwrap();
    pg.exec("postgres", "SELECT pg_reload_conf()");

    let dir = tempfile::tempdir().unwrap();
    let body = pg_spec(&pg, 500, "").replacen("postgres://postgres@", "postgres://weft_reader@", 1);
    assert!(body.contains("weft_reader@") && body.contains("WEFT_SRC_PW"));
    let spec = write(dir.path(), "spec.toml", &body);
    let s = spec.to_str().unwrap();
    let report = dir.path().join("report.json");

    let wrong = "Wrong-Sentinel-11b2";
    let o = weft(&["check", s], &[("WEFT_SRC_PW", wrong)]);
    assert_eq!(code(&o), 3, "{}", text(&o));
    assert!(text(&o).contains("password authentication failed"), "{}", text(&o));
    let mut outputs = vec![text(&o)];

    let mut c = Command::new(bin());
    let o = c.args(["check", s]).env_remove("WEFT_SRC_PW").output().unwrap();
    assert_eq!(code(&o), 2, "{}", text(&o));
    assert!(text(&o).contains("WEFT_SRC_PW is not set"), "{}", text(&o));

    // A SELECT-only role is enough for the source side of a full run.
    let o = weft(&["--log", "json", "run", s, "--report", report.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    outputs.push(text(&o));
    outputs.push(std::fs::read_to_string(&report).unwrap());
    let o = weft(&["history", s, "--json"], &[]);
    outputs.push(text(&o));
    let ledger: String = pg
        .client("dst")
        .query_one(
            "SELECT string_agg(t, '') FROM (SELECT r::text AS t FROM weftcheck.runs r UNION ALL SELECT e::text FROM weftcheck.run_events e \
             UNION ALL SELECT b::text FROM weftcheck.batches b UNION ALL SELECT v::text FROM weftcheck.verifications v) x",
            &[],
        )
        .unwrap()
        .get(0);
    outputs.push(ledger);
    outputs.push(pg.log());
    for out in &outputs {
        assert!(
            !out.contains(SECRET) && !out.contains(wrong),
            "a password leaked into:\n{out}"
        );
    }
}

#[test]
fn connectors_advises_on_a_path_and_refuses_an_untested_one() {
    let o = weft(&["connectors", "redis", "valkey", "--json"], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    let a: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(a["format"], "weftcheck.advice/v1");
    assert_eq!(a["status"], "supported with limitations");
    assert!(a["guarantees"].as_array().is_some_and(|g| !g.is_empty()));
    let o = weft(&["connectors", "postgres", "redis", "--json"], &[]);
    assert_eq!(code(&o), 1, "{}", text(&o));
    let a: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(a["status"], "refused");
    assert!(a["refusal"].as_str().is_some_and(|r| !r.is_empty()));
    let o = weft(&["connectors", "postgres", "sqlite"], &[]);
    assert_eq!(code(&o), 0);
    assert!(text(&o).contains("Atomic batches"), "{}", text(&o));
}
