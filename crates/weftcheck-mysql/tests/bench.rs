//! Copy and verification throughput on MySQL and MariaDB, the companion to the PostgreSQL E5 benchmark. Ignored by
//! default; run with `cargo test --release -p weftcheck-mysql --test bench -- --ignored --nocapture`
//! (WEFTCHECK_BENCH_ROWS to resize; the default is 200,000).
//! shortcut: single machine, client and server sharing CPUs, a local test server; a figure for regressions and
//! ratios, not a capacity claim.

use std::time::Instant;
use weftcheck_core::adapter::{Destination, Source};
use weftcheck_core::events::NullSink;
use weftcheck_core::spec::{self, Secret};
use weftcheck_core::verify::{self, Status};
use weftcheck_core::{plan, run};
use weftcheck_mysql::{MysqlDestination, MysqlSource};
use weftcheck_testkit::mysql::{Flavor, MyServer, TEST_PASSWORD};

const TABLE: &str = "CREATE TABLE accounts (id BIGINT PRIMARY KEY, email VARCHAR(255) NOT NULL, name VARCHAR(255), \
    balance DECIMAL(14,2) NOT NULL, opened DATETIME(6) NOT NULL, region INT, profile JSON) ENGINE=InnoDB";

#[test]
#[ignore = "benchmark: run explicitly in release mode"]
fn copy_and_verify_throughput() {
    let rows: i64 = std::env::var("WEFTCHECK_BENCH_ROWS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200_000);
    for flavor in [Flavor::Mysql, Flavor::Mariadb] {
        let Some(my) = MyServer::start(flavor) else { continue };
        let (src, dst, raw) = (
            my.create_database("src"),
            my.create_database("dst"),
            my.create_database("raw"),
        );
        for db in [&src, &dst, &raw] {
            my.exec_in(db, TABLE);
        }
        my.exec_in(
            &src,
            &format!(
                "CREATE TABLE digits (d INT PRIMARY KEY);
INSERT INTO digits VALUES (0),(1),(2),(3),(4),(5),(6),(7),(8),(9);
INSERT INTO accounts
 SELECT n, CONCAT('User', n, '@Example.com'), IF(n % 9 = 0, NULL, CONCAT('Name ', n)), (n * 7919 % 10000000) / 100.0,
        TIMESTAMP '2015-01-01 00:00:00' + INTERVAL n * 17 SECOND, n % 50, JSON_OBJECT('tier', n % 3, 'tags', JSON_ARRAY('a', n % 10))
 FROM (SELECT a.d + 10 * b.d + 100 * c.d + 1000 * e.d + 10000 * f.d + 100000 * g.d + 1 AS n
       FROM digits a, digits b, digits c, digits e, digits f, digits g) t
 WHERE n <= {rows};
DROP TABLE digits;
ANALYZE TABLE accounts"
            ),
        );

        // Floor: the server copies the table itself, with no client round trip, parsing or checks.
        let t = Instant::now();
        my.exec_in(&raw, &format!("INSERT INTO accounts SELECT * FROM `{src}`.accounts"));
        let raw_s = t.elapsed().as_secs_f64();

        let e = flavor.name();
        let text = format!(
            "version = 1\n[source]\nengine = \"{e}\"\nurl = \"{}\"\n[destination]\nengine = \"{e}\"\nurl = \"{}\"\n\
             [[target]]\ntable = \"accounts\"\nfrom = \"accounts\"\n[target.columns]\nid = \"id\"\nemail = \"lower(email)\"\n\
             name = \"name\"\nbalance = \"balance\"\nopened = \"opened\"\nregion = \"region\"\nprofile = \"profile\"\n",
            my.url(&src),
            my.url(&dst)
        );
        let mut spec = spec::parse(&text, None).unwrap_or_else(|e| panic!("{e:?}"));
        spec.source.password = Some(Secret::new(TEST_PASSWORD));
        spec.destination.password = Some(Secret::new(TEST_PASSWORD));
        let mut s = MysqlSource::connect(&spec.source).unwrap();
        let mut d = MysqlDestination::connect(&spec.destination).unwrap();
        let (sd, dd) = (s.discover().unwrap(), d.discover().unwrap());
        let plan = plan::compile(&spec, &sd, &dd).unwrap_or_else(|e| panic!("{e:?}"));

        let t = Instant::now();
        let report = run::run(&spec, &plan, &mut s, &mut d, &mut NullSink).unwrap();
        let copy_s = t.elapsed().as_secs_f64();
        assert_eq!(report.targets[0].written, rows);

        let t = Instant::now();
        let v = verify::verify(&spec, &plan, None, &mut s, &mut d, &mut NullSink).unwrap();
        let verify_s = t.elapsed().as_secs_f64();
        assert_eq!(v.status, Status::Passed, "{:#}", v.report);

        let rate = |x: f64| rows as f64 / x;
        eprintln!(
            "{e} benchmark: {rows} rows, batch_size {}\n  server-side INSERT…SELECT {raw_s:>7.2} s  {:>9.0} rows/s\n  \
             weftcheck run          {copy_s:>7.2} s  {:>9.0} rows/s  ({:.1}x the server-side copy)\n  \
             weftcheck verify       {verify_s:>7.2} s  {:>9.0} rows/s  ({:.2}x the run)",
            spec.run.batch_size,
            rate(raw_s),
            rate(copy_s),
            copy_s / raw_s,
            rate(verify_s),
            verify_s / copy_s
        );
    }
}
