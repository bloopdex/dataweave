//! The YugabyteDB engine end to end through the `weftcheck` binary, against a real secure-mode server
//! (docs/connectors/yugabytedb.md): identity, TLS with CA verification, password authentication that never leaks,
//! discovery, range-sharded sources and hash-sharded destinations, refusal of hash-sharded sources (E122), a
//! least-privilege source role, the advisory run lock and its server flag, process crashes at every failpoint with
//! an exact resume, verification, and detection of a tampered value. The server is shared (Linux CI starts it), so
//! each test works in its own databases.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use weftcheck_core::spec;
use weftcheck_testkit::yugabyte::{TEST_PASSWORD, YbServer};

// Sources are range-sharded (ASC keys); destinations keep YugabyteDB's default hash sharding.
const SCHEMA: &str = "
CREATE TABLE accounts (id bigint, email varchar(60) NOT NULL, active boolean NOT NULL,
    balance numeric(12,2) NOT NULL, score double precision, opened date NOT NULL, seen timestamptz, token uuid NOT NULL,
    prefs jsonb, blob bytea, PRIMARY KEY (id ASC));
CREATE TABLE notes (id bigint, account_id bigint NOT NULL REFERENCES accounts, body text NOT NULL, PRIMARY KEY (id ASC));
CREATE TABLE events (kind text NOT NULL, at timestamp NOT NULL);
";

const DATA: &str = "
INSERT INTO accounts SELECT g, 'a' || g || '@x.org', g % 2 = 0, g * 1.25,
    CASE WHEN g % 5 = 0 THEN NULL ELSE g / 3.0 END, DATE '2020-01-01' + g,
    TIMESTAMPTZ '2024-01-01 00:00:00.123456+00' + g * INTERVAL '1 hour',
    ('00000000-0000-4000-8000-' || lpad(g::text, 12, '0'))::uuid, jsonb_build_object('g', g, 'nested', ARRAY[g, g]),
    CASE WHEN g % 7 = 0 THEN NULL ELSE convert_to(repeat('é', g % 50), 'UTF8') END
FROM generate_series(1, 1200) AS g;
INSERT INTO notes SELECT g, 1 + g % 1200, 'note ' || g FROM generate_series(1, 2500) AS g;
INSERT INTO notes VALUES (900000, 7, repeat('é', 300000));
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

struct Dbs {
    yb: YbServer,
    src: String,
    dst: String,
}

fn weft(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_weftcheck"));
    c.args(args)
        .env("WEFT_YB_PW", TEST_PASSWORD)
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

fn endpoint(yb: &YbServer, engine: &str, url: &str, tls: &str) -> String {
    let ca = if tls == "verify-full" {
        format!("ca_file = '{}'\n", yb.ca_file().display())
    } else {
        String::new()
    };
    format!("engine = \"{engine}\"\nurl = \"{url}\"\npassword_env = \"WEFT_YB_PW\"\ntls = \"{tls}\"\n{ca}")
}

fn spec_text(d: &Dbs, tls: &str, batch: usize) -> String {
    format!(
        "version = 1\n[source]\n{}[destination]\n{}[run]\nbatch_size = {batch}\n{TARGETS}",
        endpoint(&d.yb, "yugabytedb", &d.yb.url(&d.src), tls),
        endpoint(&d.yb, "yugabytedb", &d.yb.url(&d.dst), tls)
    )
}

fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    p
}

fn setup() -> Option<Dbs> {
    let yb = YbServer::start()?;
    let src = yb.create_database("src");
    let dst = yb.create_database("dst");
    yb.exec(&src, &format!("{SCHEMA}{DATA}"));
    yb.exec(&dst, &SCHEMA.replace(", PRIMARY KEY (id ASC)", ", PRIMARY KEY (id)"));
    Some(Dbs { yb, src, dst })
}

#[test]
fn yugabytedb_end_to_end_through_the_cli() {
    let Some(d) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let spec = write(dir.path(), "spec.toml", &spec_text(&d, "verify-full", 400));
    let s = spec.to_str().unwrap();

    // Discovery: PostgreSQL types; the hidden row id of a table without a primary key is not a column.
    let o = weft(&["discover", s, "--side", "source", "--json"], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    let disc: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let table = |t: &str| {
        disc["tables"]
            .as_array()
            .and_then(|ts| ts.iter().find(|x| x["name"] == t))
            .cloned()
            .unwrap_or_else(|| panic!("table {t} missing: {disc:#}"))
    };
    let col = |t: &str, c: &str| {
        table(t)["columns"]
            .as_array()
            .and_then(|cols| cols.iter().find(|x| x["name"] == c))
            .cloned()
            .unwrap_or_else(|| panic!("{t}.{c} missing: {disc:#}"))
    };
    assert_eq!(col("accounts", "email")["type"], "Text(60)", "{disc:#}");
    assert_eq!(col("accounts", "id")["type"], "Int64");
    assert_eq!(col("accounts", "balance")["type"], "Decimal(12,2)");
    assert_eq!(col("accounts", "prefs")["type"], "Json(binary)");
    let events = table("events");
    assert!(
        !events.to_string().contains("ybrowid"),
        "hidden column listed: {events:#}"
    );
    assert_eq!(events["primary_key"], serde_json::json!([]), "{events:#}");

    // Range-sharded source, hash-sharded destination.
    let o = weft(&["run", s, "--json"], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    assert!(text(&o).contains("\"passed\""), "{}", text(&o));
    let yb = &d.yb;
    assert_eq!(yb.scalar(&d.dst, "SELECT count(*) FROM accounts"), "1200");
    assert_eq!(yb.scalar(&d.dst, "SELECT count(*) FROM notes"), "2501");
    assert_eq!(
        yb.scalar(&d.dst, "SELECT length(body) FROM notes WHERE id = 900000"),
        "300000"
    );
    assert_eq!(
        yb.scalar(&d.dst, "SELECT count(*) FROM accounts WHERE blob IS NULL"),
        "171"
    );
    assert_eq!(
        yb.scalar(
            &d.dst,
            "SET TimeZone = 'UTC'; SELECT seen::text FROM accounts WHERE id = 1"
        ),
        "2024-01-01 01:00:00.123456+00"
    );

    // A value changed behind Weftcheck's back is found.
    yb.exec(&d.dst, "UPDATE accounts SET email = 'X@X.ORG' WHERE id = 7");
    let o = weft(&["verify", s, "--json"], &[]);
    assert_eq!(code(&o), 1, "{}", text(&o));
    assert!(text(&o).contains("\"changed\""), "{}", text(&o));
}

#[test]
fn a_hash_sharded_source_is_refused_and_postgres_is_not_yugabytedb() {
    let Some(d) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    // The destination's tables are hash-sharded: as a source they cannot be read by key range.
    let swapped = format!(
        "version = 1\n[source]\n{}[destination]\n{}[run]\nbatch_size = 100\n{TARGETS}",
        endpoint(&d.yb, "yugabytedb", &d.yb.url(&d.dst), "verify-full"),
        endpoint(&d.yb, "yugabytedb", &d.yb.url(&d.src), "verify-full")
    );
    let path = write(dir.path(), "hash.toml", &swapped);
    let o = weft(&["check", path.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 2, "{}", text(&o));
    assert!(text(&o).contains("E122"), "{}", text(&o));
    assert!(text(&o).contains("hash-sharded"), "{}", text(&o));

    // engine = "postgres" on a YugabyteDB server is refused before anything else is sent, with the engine to use.
    let body = spec_text(&d, "verify-full", 100).replace("engine = \"yugabytedb\"", "engine = \"postgres\"");
    let path = write(dir.path(), "postgres.toml", &body);
    let o = weft(&["check", path.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 2, "{}", text(&o));
    assert!(text(&o).contains("the server is YugabyteDB"), "{}", text(&o));
    assert!(text(&o).contains("engine = \"yugabytedb\""), "{}", text(&o));
    assert_eq!(
        d.yb.scalar(&d.dst, "SELECT count(*) FROM pg_namespace WHERE nspname = 'weftcheck'"),
        "0",
        "a refused destination was written to"
    );
}

#[test]
fn tls_and_password_authentication_are_enforced_and_never_leak() {
    let Some(d) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    // A secure server refuses plaintext.
    let plain = write(dir.path(), "plain.toml", &spec_text(&d, "disable", 100));
    let o = weft(&["check", plain.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 3, "{}", text(&o));
    // verify-full without the server's CA: its certificate is not trusted.
    let body = spec_text(&d, "verify-full", 100).replace(&format!("ca_file = '{}'\n", d.yb.ca_file().display()), "");
    let untrusted = write(dir.path(), "untrusted.toml", &body);
    let o = weft(&["check", untrusted.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 3, "{}", text(&o));
    assert!(text(&o).to_lowercase().contains("certificate"), "{}", text(&o));
    // require: encrypted without verifying the name (accepted).
    let require = write(dir.path(), "require.toml", &spec_text(&d, "require", 100));
    let o = weft(&["check", require.to_str().unwrap()], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    // A wrong password is refused, and neither password appears anywhere.
    let good = write(dir.path(), "good.toml", &spec_text(&d, "verify-full", 100));
    let wrong = "Wrong-Sentinel-11b2";
    let o = weft(&["check", good.to_str().unwrap()], &[("WEFT_YB_PW", wrong)]);
    assert_eq!(code(&o), 3, "{}", text(&o));
    assert!(text(&o).contains("password authentication failed"), "{}", text(&o));
    for out in [text(&o), text(&weft(&["check", good.to_str().unwrap()], &[]))] {
        assert!(!out.contains(wrong) && !out.contains(TEST_PASSWORD), "{out}");
    }
}

#[test]
fn a_select_only_role_can_be_the_source() {
    let Some(d) = setup() else { return };
    let role = format!("reader_{}", d.src);
    d.yb.exec(
        &d.src,
        &format!(
            "CREATE ROLE {role} LOGIN PASSWORD '{TEST_PASSWORD}'; GRANT CONNECT ON DATABASE {} TO {role}; \
             GRANT USAGE ON SCHEMA public TO {role}; GRANT SELECT ON accounts, notes TO {role}",
            d.src
        ),
    );
    let dir = tempfile::tempdir().unwrap();
    let body = spec_text(&d, "verify-full", 500).replacen(
        &format!("{}@", weftcheck_testkit::yugabyte::TEST_USER),
        &format!("{role}@"),
        1,
    );
    assert!(body.contains(&role), "{body}");
    let path = write(dir.path(), "spec.toml", &body);
    let o = weft(&["run", path.to_str().unwrap(), "--json"], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    assert!(text(&o).contains("\"passed\""), "{}", text(&o));
}

#[test]
fn only_one_run_holds_the_lock_and_the_lock_needs_its_flag() {
    let Some(d) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "spec.toml", &spec_text(&d, "verify-full", 100));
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
    drop(b);

    // Without advisory locks the run lock would not exclude anything: such a server is refused.
    d.yb.exec(
        &d.dst,
        &format!("ALTER DATABASE {} SET yb_enable_advisory_locks = off", d.dst),
    );
    let e = weftcheck_connectors::open_destination(&s.destination)
        .err()
        .expect("opened a destination without advisory locks");
    assert!(e.message.contains("advisory locks are disabled"), "{}", e.message);
}

/// Kills the process at a failpoint, then resumes and verifies. Requires `--features failpoints`.
#[cfg(feature = "failpoints")]
#[test]
fn a_process_crash_at_every_failpoint_resumes_exactly() {
    let Some(d) = setup() else { return };
    let dir = tempfile::tempdir().unwrap();
    let spec = write(dir.path(), "spec.toml", &spec_text(&d, "verify-full", 300));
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
    assert_eq!(d.yb.scalar(&d.dst, "SELECT count(*) FROM weftcheck.batches"), "2");
    let o = weft(&["run", s], &[]);
    assert_eq!(code(&o), 0, "{}", text(&o));
    assert!(text(&o).contains("resumed and completed"), "{}", text(&o));
    assert_eq!(d.yb.scalar(&d.dst, "SELECT count(*) FROM accounts"), "1200");
    assert_eq!(d.yb.scalar(&d.dst, "SELECT count(*) FROM notes"), "2501");
}
