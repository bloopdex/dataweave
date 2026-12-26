//! The CockroachDB connector end to end through the `weftcheck` binary, against real secure-mode nodes
//! (docs/connectors/cockroachdb.md): TLS with CA verification, password authentication that never leaks, discovery
//! of CockroachDB types and hidden columns, large values, the run lock, process crashes at every failpoint with an
//! exact resume, verification, and detection of a tampered value.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use weftcheck_core::spec;
use weftcheck_testkit::cockroach::{CrdbServer, TEST_PASSWORD};

const SCHEMA: &str = "
CREATE TABLE accounts (id INT8 PRIMARY KEY, email STRING(60) NOT NULL, active BOOL NOT NULL,
    balance DECIMAL(12,2) NOT NULL, score FLOAT8, opened DATE NOT NULL, seen TIMESTAMPTZ, token UUID NOT NULL,
    prefs JSONB, blob BYTES);
CREATE TABLE notes (id INT8 PRIMARY KEY, account_id INT8 NOT NULL REFERENCES accounts, body STRING NOT NULL);
";

const DATA: &str = "
INSERT INTO accounts SELECT g, 'a' || g::STRING || '@x.org', g % 2 = 0, g * 1.25,
    CASE WHEN g % 5 = 0 THEN NULL ELSE g / 3.0 END, DATE '2020-01-01' + g::INT8,
    TIMESTAMPTZ '2024-01-01 00:00:00.123456+00' + g * INTERVAL '1 hour',
    ('00000000-0000-4000-8000-' || lpad(g::STRING, 12, '0'))::UUID, jsonb_build_object('g', g, 'nested', ARRAY[g, g]),
    CASE WHEN g % 7 = 0 THEN NULL ELSE repeat('é', g % 50)::BYTES END
FROM generate_series(1, 1200) AS g;
INSERT INTO notes SELECT g, 1 + g % 1200, 'note ' || g::STRING FROM generate_series(1, 2500) AS g;
INSERT INTO notes VALUES (900000, 7, repeat('é', 300000));
CREATE TABLE events (kind STRING NOT NULL, at TIMESTAMP NOT NULL);
INSERT INTO events VALUES ('a', '2024-01-01 00:00:00');
";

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
blob = "blob"

[[target]]
table = "notes"
from = "notes"
[target.columns]
id = "id"
account_id = "account_id"
body = "body"
"#;

fn weft(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_weftcheck"));
    c.args(args)
        .env("WEFT_CRDB_PW", TEST_PASSWORD)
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

fn endpoint(node: &CrdbServer, db: &str, tls: &str) -> String {
    let ca = if tls == "verify-full" {
        format!("ca_file = '{}'\n", node.ca_file().display())
    } else {
        String::new()
    };
    format!(
        "engine = \"cockroachdb\"\nurl = \"{}\"\npassword_env = \"WEFT_CRDB_PW\"\ntls = \"{tls}\"\n{ca}",
        node.url(db)
    )
}

fn spec_text(node: &CrdbServer, tls: &str, batch: usize) -> String {
    format!(
        "version = 1\n[source]\n{}[destination]\n{}[run]\nbatch_size = {batch}\n{TARGETS}",
        endpoint(node, "src", tls),
        endpoint(node, "dst", tls)
    )
}

fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    p
}

fn setup() -> Option<CrdbServer> {
    let node = CrdbServer::start()?;
    node.create_database("src");
    node.create_database("dst");
    node.exec(Some("src"), &format!("{SCHEMA}{DATA}"));
    node.exec(Some("dst"), SCHEMA);
    Some(node)
}

#[test]
fn cockroachdb_end_to_end_through_the_cli() {
    let Some(node) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let spec = write(dir.path(), "spec.toml", &spec_text(&node, "verify-full", 400));
    let s = spec.to_str().unwrap();

    // Discovery: CockroachDB types map to canonical ones; the hidden rowid is not a column and not a key.
    let o = weft(&["discover", s, "--side", "source", "--json"], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    let d: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let table = |t: &str| {
        d["tables"]
            .as_array()
            .and_then(|ts| ts.iter().find(|x| x["name"] == t))
            .cloned()
            .unwrap_or_else(|| panic!("table {t} missing: {d:#}"))
    };
    let col = |t: &str, c: &str| {
        table(t)["columns"]
            .as_array()
            .and_then(|cols| cols.iter().find(|x| x["name"] == c))
            .cloned()
            .unwrap_or_else(|| panic!("{t}.{c} missing: {d:#}"))
    };
    assert_eq!(col("accounts", "email")["type"], "Text(60)", "{d:#}");
    assert_eq!(col("accounts", "id")["type"], "Int64");
    assert_eq!(col("accounts", "balance")["type"], "Decimal(12,2)");
    assert_eq!(col("accounts", "prefs")["type"], "Json(binary)");
    let events = &table("events");
    assert!(
        !events.to_string().contains("rowid"),
        "hidden column listed: {events:#}"
    );
    assert_eq!(events["primary_key"], serde_json::json!([]), "{events:#}");

    let o = weft(&["run", s, "--json"], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    assert!(text(&o).contains("\"passed\""), "{}", text(&o));
    assert_eq!(node.scalar("dst", "SELECT count(*) FROM accounts"), "1200");
    assert_eq!(node.scalar("dst", "SELECT count(*) FROM notes"), "2501");
    assert_eq!(
        node.scalar("dst", "SELECT length(body) FROM notes WHERE id = 900000"),
        "300000"
    );
    assert_eq!(
        node.scalar("dst", "SELECT count(*) FROM accounts WHERE blob IS NULL"),
        "171"
    );
    assert_eq!(
        node.scalar("dst", "SELECT seen::STRING FROM accounts WHERE id = 1"),
        "2024-01-01 01:00:00.123456+00"
    );

    // A value changed behind Weftcheck's back is found.
    node.exec(Some("dst"), "UPDATE accounts SET email = 'X@X.ORG' WHERE id = 7");
    let o = weft(&["verify", s, "--json"], &[]);
    assert_eq!(code(&o), 1, "{}", text(&o));
    assert!(text(&o).contains("\"changed\""), "{}", text(&o));
}

#[test]
fn tls_and_password_authentication_are_enforced_and_never_leak() {
    let Some(node) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    // A secure node refuses plaintext.
    let plain = write(dir.path(), "plain.toml", &spec_text(&node, "disable", 100));
    let o = weft(&["check", plain.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 3, "{}", text(&o));
    // verify-full without the node's CA: the self-signed certificate is not trusted.
    let body = spec_text(&node, "verify-full", 100).replace(&format!("ca_file = '{}'\n", node.ca_file().display()), "");
    let untrusted = write(dir.path(), "untrusted.toml", &body);
    let o = weft(&["check", untrusted.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 3, "{}", text(&o));
    assert!(text(&o).to_lowercase().contains("certificate"), "{}", text(&o));
    // require: encrypted without verifying the name (accepted).
    let require = write(dir.path(), "require.toml", &spec_text(&node, "require", 100));
    let o = weft(&["check", require.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    // A wrong password is refused, and neither password appears anywhere.
    let good = write(dir.path(), "good.toml", &spec_text(&node, "verify-full", 100));
    let wrong = "Wrong-Sentinel-11b2";
    let o = weft(&["check", good.to_str().unwrap()], &[("WEFT_CRDB_PW", wrong)]);
    assert_eq!(code(&o), 3, "{}", text(&o));
    assert!(text(&o).contains("password authentication failed"), "{}", text(&o));
    for out in [text(&o), text(&weft(&["check", good.to_str().unwrap()], &[]))] {
        assert!(!out.contains(wrong) && !out.contains(TEST_PASSWORD), "{out}");
    }
}

#[test]
fn only_one_run_holds_the_lock() {
    let Some(node) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "spec.toml", &spec_text(&node, "verify-full", 100));
    let mut s = spec::load(&path).unwrap();
    s.destination.password = Some(spec::Secret::new(TEST_PASSWORD));
    let mut a = weftcheck_connectors::open_destination(&s.destination).unwrap();
    a.lock().unwrap();
    let mut b = weftcheck_connectors::open_destination(&s.destination).unwrap();
    let e = b.lock().unwrap_err();
    assert!(e.message.contains("another Weftcheck process"), "{}", e.message);
    a.lock().expect("the holder keeps its lock");
    drop(a);
    b.lock().expect("released when its holder's connection closes");
}

/// Kills the process at a failpoint, then resumes and verifies. Requires `--features failpoints`.
#[cfg(feature = "failpoints")]
#[test]
fn a_process_crash_at_every_failpoint_resumes_exactly() {
    let Some(node) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let spec = write(dir.path(), "spec.toml", &spec_text(&node, "verify-full", 300));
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
    assert_eq!(node.scalar("dst", "SELECT count(*) FROM weftcheck.batches"), "2");
    let o = weft(&["run", s], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    assert!(text(&o).contains("resumed and completed"), "{}", text(&o));
    assert_eq!(node.scalar("dst", "SELECT count(*) FROM accounts"), "1200");
    assert_eq!(node.scalar("dst", "SELECT count(*) FROM notes"), "2501");
}
