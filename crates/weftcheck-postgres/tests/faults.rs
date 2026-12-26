//! Evidence E1 (docs/research/phase-0-research.md): every seeded destination fault is detected by verification, and
//! changes that are not faults raise no alarm. Each case starts from a byte-identical clone of one migrated
//! destination (CREATE DATABASE … TEMPLATE), applies one fault with SQL, and verifies. Real PostgreSQL, no mocks.

use weftcheck_core::adapter::{Destination, Source};
use weftcheck_core::events::NullSink;
use weftcheck_core::verify::{self, Status};
use weftcheck_core::{plan, run, spec};
use weftcheck_postgres::{PgDestination, PgSource};
use weftcheck_testkit::PgCluster;

const SOURCE: &str = r#"
CREATE TABLE people (id int PRIMARY KEY, name text NOT NULL, email text, born date, score numeric(10,3),
    ratio float8, seen timestamptz, tags jsonb);
CREATE TABLE posts (id int PRIMARY KEY, author int REFERENCES people, title text NOT NULL);
INSERT INTO people SELECT g, 'Person ' || g, CASE WHEN g % 4 = 0 THEN NULL ELSE 'p' || g || '@x.org' END,
    date '1970-01-01' + g * 11, g * 1.125, g / 7.0,
    timestamptz '2020-01-01 00:00:00+00' + g * interval '1 minute 1.5 seconds',
    jsonb_build_object('g', g, 'odd', g % 2 = 1) FROM generate_series(1, 400) g;
INSERT INTO posts SELECT g, 1 + g % 400, 'Post ' || g FROM generate_series(1, 900) g;
UPDATE posts SET title = 'Caf' || U&'\00E9' WHERE id = 8;
"#;

const DEST: &str = r#"
CREATE TABLE people (id int PRIMARY KEY, name text NOT NULL, email text, born date, score numeric(10,3),
    ratio float8, seen timestamptz, tags jsonb);
CREATE TABLE posts (id int PRIMARY KEY, author int REFERENCES people, title text NOT NULL);
"#;

const TARGETS: &str = r#"
[[target]]
table = "people"
from = "people"
[target.columns]
id = "id"
name = "upper(name)"
email = "lower(email)"
born = "born"
score = "score"
ratio = "ratio"
seen = "seen"
tags = "tags"

[[target]]
table = "posts"
from = "posts"
[target.columns]
id = "id"
author = "author"
title = "title"
"#;

/// (name, SQL applied to the migrated destination, the evidence verification must report: a discrepancy kind,
/// "dangling", or "" for a negative control that must pass)
const CASES: &[(&str, &str, &str)] = &[
    ("row deleted", "DELETE FROM posts WHERE id = 500", "missing"),
    (
        "table emptied",
        "ALTER TABLE posts DROP CONSTRAINT posts_author_fkey; DELETE FROM people",
        "missing",
    ),
    ("row added", "INSERT INTO posts VALUES (5000, 1, 'extra')", "extra"),
    (
        "text changed",
        "UPDATE people SET name = 'PERSON 13 X' WHERE id = 13",
        "changed",
    ),
    (
        "text case changed",
        "UPDATE people SET email = upper(email) WHERE id = 14",
        "changed",
    ),
    (
        "trailing space added",
        "UPDATE posts SET title = title || ' ' WHERE id = 7",
        "changed",
    ),
    (
        "unicode normalization (NFC to NFD)",
        r"UPDATE posts SET title = 'Cafe' || U&'\0301' WHERE id = 8",
        "changed",
    ),
    (
        "value set to NULL",
        "UPDATE people SET email = NULL WHERE id = 15",
        "changed",
    ),
    (
        "NULL set to a value",
        "UPDATE people SET email = 'p16@x.org' WHERE id = 16",
        "changed",
    ),
    (
        "decimal changed in the last digit",
        "UPDATE people SET score = score + 0.001 WHERE id = 17",
        "changed",
    ),
    (
        "float changed by one part in 1e12",
        "UPDATE people SET ratio = ratio * (1 + 1e-12) WHERE id = 18",
        "changed",
    ),
    (
        "timestamp moved 1 microsecond",
        "UPDATE people SET seen = seen + interval '1 microsecond' WHERE id = 19",
        "changed",
    ),
    (
        "date moved 1 day",
        "UPDATE people SET born = born + 1 WHERE id = 20",
        "changed",
    ),
    (
        "json value changed",
        r#"UPDATE people SET tags = tags || '{"g": 0}' WHERE id = 21"#,
        "changed",
    ),
    (
        "json key added",
        r#"UPDATE people SET tags = tags || '{"x": null}' WHERE id = 22"#,
        "changed",
    ),
    (
        "two values swapped (counts and sums unchanged)",
        "UPDATE posts SET title = CASE id WHEN 30 THEN 'Post 31' ELSE 'Post 30' END WHERE id IN (30, 31)",
        "changed",
    ),
    (
        "reference moved to another parent",
        "UPDATE posts SET author = 2 WHERE id = 40",
        "changed",
    ),
    (
        "dangling reference",
        "ALTER TABLE posts DROP CONSTRAINT posts_author_fkey; UPDATE posts SET author = 9999 WHERE id = 41",
        "dangling",
    ),
    (
        "duplicate row",
        "ALTER TABLE posts DROP CONSTRAINT posts_pkey; INSERT INTO posts SELECT * FROM posts WHERE id = 42",
        "duplicate",
    ),
    ("key changed", "UPDATE posts SET id = 6000 WHERE id = 43", "missing"),
    // Negative controls: the data is unchanged, so verification must pass.
    ("no-op update", "UPDATE people SET name = name", ""),
    (
        "physical order rewritten",
        "CLUSTER people USING people_pkey; VACUUM FULL posts",
        "",
    ),
    (
        "same jsonb rebuilt with keys in another order",
        "UPDATE people SET tags = jsonb_build_object('odd', tags->'odd', 'g', tags->'g') WHERE id = 23",
        "",
    ),
    (
        "row deleted and re-inserted",
        "CREATE TABLE t AS SELECT * FROM posts WHERE id = 44; DELETE FROM posts WHERE id = 44; \
         INSERT INTO posts SELECT * FROM t; DROP TABLE t",
        "",
    ),
    (
        "unrelated table added",
        "CREATE TABLE other (a int); INSERT INTO other VALUES (1)",
        "",
    ),
];

/// Runs each `;`-separated statement on its own (VACUUM refuses the implicit transaction of a multi-statement query).
fn apply(pg: &PgCluster, sql: &str) {
    let mut c = pg.client("dst");
    for stmt in sql.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        c.batch_execute(stmt).unwrap_or_else(|e| panic!("{e}\n{stmt}"));
    }
}

#[test]
fn every_seeded_fault_is_detected_and_no_false_alarm_is_raised() {
    let Some(pg) = PgCluster::start() else { return };
    pg.create_database("src");
    pg.create_database("dst");
    pg.exec("src", SOURCE);
    pg.exec("dst", DEST);
    let text = format!(
        "version = 1\n[source]\nengine = \"postgres\"\nurl = \"{}\"\n[destination]\nengine = \"postgres\"\nurl = \"{}\"\n[run]\nbatch_size = 128\n{TARGETS}",
        pg.url("src"),
        pg.url("dst")
    );
    let spec = spec::parse(&text, None).unwrap();
    // One plan, compiled against the schema the run wrote into: faults that must drop a constraint to exist at all
    // (a duplicate key, a dangling reference) do not change what verification expects.
    let plan = {
        let mut src = PgSource::connect(&spec.source).unwrap();
        let mut dst = PgDestination::connect(&spec.destination).unwrap();
        let (s, d) = (src.discover().unwrap(), dst.discover().unwrap());
        let p = plan::compile(&spec, &s, &d).unwrap_or_else(|e| panic!("{e} {:#?}", e.diagnostics));
        run::run(&spec, &p, &mut src, &mut dst, &mut NullSink).unwrap();
        p
    };
    pg.exec("postgres", "CREATE DATABASE pristine TEMPLATE dst");

    let (mut detected, mut faults, mut rows) = (0, 0, Vec::new());
    for &(name, sql, evidence) in [("baseline (no change)", "", "")].iter().chain(CASES) {
        pg.exec("postgres", "DROP DATABASE dst WITH (FORCE)");
        pg.exec("postgres", "CREATE DATABASE dst TEMPLATE pristine");
        apply(&pg, sql);
        let mut src = PgSource::connect(&spec.source).unwrap();
        let mut dst = PgDestination::connect(&spec.destination).unwrap();
        let v = verify::verify(&spec, &plan, None, &mut src, &mut dst, &mut NullSink)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let r = &v.report;
        // Which kinds of evidence the report holds, so a fault counts only when it is detected for the right reason.
        let mut found: Vec<&str> = ["missing", "extra", "duplicate", "changed"]
            .into_iter()
            .filter(|k| {
                r["targets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|t| t["discrepancies"][*k].as_array().is_some_and(|l| !l.is_empty()))
            })
            .collect();
        if r["relationships"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["dangling"].as_i64() > Some(0))
        {
            found.push("dangling");
        }
        rows.push(format!(
            "  {name:<48} {:<9} {:<15} {}",
            if evidence.is_empty() { "-" } else { evidence },
            v.status.as_str(),
            found.join(",")
        ));
        if evidence.is_empty() {
            assert_eq!(v.status, Status::Passed, "{name}: false alarm\n{r:#}");
        } else {
            faults += 1;
            assert_eq!(v.status, Status::Failed, "{name}: not detected\n{r:#}");
            assert!(
                found.contains(&evidence),
                "{name}: expected {evidence}, found {found:?}\n{r:#}"
            );
            detected += 1;
        }
    }
    eprintln!(
        "E1 fault corpus: {detected}/{faults} seeded faults detected with the expected evidence, 0 false alarms\n  {:<48} {:<9} {:<15} evidence found\n{}",
        "case",
        "expected",
        "status",
        rows.join("\n")
    );
}
