//! Evidence E5 (performance): wall time of copy and of verification on one machine, against a raw COPY pipe that
//! moves the same rows with no transformation or checks. Ignored by default; run with
//! `cargo test --release -p weftcheck-postgres --test bench -- --ignored --nocapture` (WEFTCHECK_BENCH_ROWS to resize).
//! shortcut: single machine, client and server sharing CPUs, fsync=off; a figure for regressions and ratios, not a
//! capacity claim. Upgrade to a dedicated harness with separate hosts before publishing throughput numbers.

use std::io::{Read, Write};
use std::time::Instant;
use weftcheck_core::adapter::{Destination, Source};
use weftcheck_core::events::NullSink;
use weftcheck_core::verify::{self, Status};
use weftcheck_core::{plan, run, spec};
use weftcheck_postgres::{PgDestination, PgSource};
use weftcheck_testkit::PgCluster;

const TABLE: &str = "CREATE TABLE accounts (id bigint PRIMARY KEY, email text NOT NULL, name text, balance numeric(14,2) \
    NOT NULL, opened timestamptz NOT NULL, region int, profile jsonb)";

#[test]
#[ignore = "benchmark: run explicitly in release mode"]
fn copy_and_verify_throughput() {
    let Some(pg) = PgCluster::start() else { return };
    let rows: i64 = std::env::var("WEFTCHECK_BENCH_ROWS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000_000);
    for db in ["src", "dst", "raw"] {
        pg.create_database(db);
        pg.exec(db, TABLE);
    }
    pg.exec(
        "src",
        &format!(
            "INSERT INTO accounts SELECT g, 'User' || g || '@Example.com', CASE WHEN g % 9 = 0 THEN NULL ELSE 'Name ' || g END,
                (g * 7919 % 10000000) / 100.0, timestamptz '2015-01-01 00:00:00+00' + g * interval '17 seconds',
                g % 50, jsonb_build_object('tier', g % 3, 'tags', jsonb_build_array('a', g % 10))
             FROM generate_series(1::bigint, {rows}) g; ANALYZE accounts"
        ),
    );
    let bytes = pg.scalar_i64("src", "SELECT pg_total_relation_size('accounts')");

    // Floor: COPY out of one database into the other through this process, no parsing or checking.
    let t = Instant::now();
    let mut buf = Vec::new();
    pg.client("src")
        .copy_out("COPY accounts TO STDOUT")
        .unwrap()
        .read_to_end(&mut buf)
        .unwrap();
    let mut raw = pg.client("raw");
    let mut w = raw.copy_in("COPY accounts FROM STDIN").unwrap();
    w.write_all(&buf).unwrap();
    w.finish().unwrap();
    let raw_s = t.elapsed().as_secs_f64();

    let text = format!(
        r#"version = 1
[source]
engine = "postgres"
url = "{}"
[destination]
engine = "postgres"
url = "{}"
[[target]]
table = "accounts"
from = "accounts"
[target.columns]
id = "id"
email = "lower(email)"
name = "name"
balance = "balance"
opened = "opened"
region = "region"
profile = "profile"
"#,
        pg.url("src"),
        pg.url("dst")
    );
    let spec = spec::parse(&text, None).unwrap();
    let mut src = PgSource::connect(&spec.source).unwrap();
    let mut dst = PgDestination::connect(&spec.destination).unwrap();
    let (s, d) = (src.discover().unwrap(), dst.discover().unwrap());
    let plan = plan::compile(&spec, &s, &d).unwrap();

    // Read side alone: page the source the way a run does, with no transform or write.
    let t = Instant::now();
    let (mut after, mut read) = (None::<Vec<weftcheck_core::model::Value>>, 0);
    loop {
        let page = src
            .page(&plan.targets[0], after.as_deref(), spec.run.batch_size)
            .unwrap();
        let Some(last) = page.last() else { break };
        read += page.len();
        after = Some(plan.targets[0].source_key.iter().map(|&k| last[k].clone()).collect());
    }
    let read_s = t.elapsed().as_secs_f64();
    assert_eq!(read as i64, rows);

    let t = Instant::now();
    let report = run::run(&spec, &plan, &mut src, &mut dst, &mut NullSink).unwrap();
    let copy_s = t.elapsed().as_secs_f64();
    assert_eq!(report.targets[0].written, rows);

    let t = Instant::now();
    let v = verify::verify(&spec, &plan, None, &mut src, &mut dst, &mut NullSink).unwrap();
    let verify_s = t.elapsed().as_secs_f64();
    assert_eq!(v.status, Status::Passed, "{:#}", v.report);

    let rate = |s: f64| rows as f64 / s;
    eprintln!(
        "E5 benchmark: {rows} rows, {:.0} MiB on disk, batch_size {}\n  raw COPY pipe  {raw_s:>7.2} s  {:>9.0} rows/s\n  \
         source paging  {read_s:>7.2} s  {:>9.0} rows/s  (read side of the run)\n  weftcheck run  {copy_s:>7.2} s  {:>9.0} rows/s  ({:.1}x raw COPY)\n  weftcheck verify {verify_s:>5.2} s  {:>9.0} rows/s  \
         ({:.2}x the run)",
        bytes as f64 / 1048576.0,
        spec.run.batch_size,
        rate(raw_s),
        rate(read_s),
        rate(copy_s),
        copy_s / raw_s,
        rate(verify_s),
        verify_s / copy_s
    );
}
