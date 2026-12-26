//! The MySQL, MariaDB and TiDB connector against real servers (each test runs once per configured flavor): type mapping
//! and exact round trips of every supported type, authentication, read-only sources, value checks before writing,
//! transactional tables only, the destination lock, TLS without plaintext fallback, and batch atomicity with resume.

use weftcheck_core::adapter::{Destination, Source};
use weftcheck_core::events::NullSink;
use weftcheck_core::model::{CanonicalType as C, Value};
use weftcheck_core::spec::{self, Secret, Spec, TlsMode};
use weftcheck_core::verify::Status;
use weftcheck_core::{ErrorKind, plan, run, verify};
use weftcheck_mysql::{MysqlDestination, MysqlSource};
use weftcheck_testkit::mysql::{Flavor, MyServer, TEST_PASSWORD};

fn servers() -> Vec<MyServer> {
    [Flavor::Mysql, Flavor::Mariadb, Flavor::Tidb]
        .into_iter()
        .filter_map(MyServer::start)
        .collect()
}

fn spec_for(my: &MyServer, src: &str, dst: &str, body: &str) -> Spec {
    let e = my.flavor.name();
    let text = format!(
        "version = 1\n[source]\nengine = \"{e}\"\nurl = \"{}\"\n[destination]\nengine = \"{e}\"\nurl = \"{}\"\n{body}",
        my.url(src),
        my.url(dst)
    );
    let mut s = spec::parse(&text, None).unwrap_or_else(|e| panic!("{e:?}"));
    s.source.password = Some(Secret::new(TEST_PASSWORD));
    s.destination.password = Some(Secret::new(TEST_PASSWORD));
    s
}

struct Opened {
    src: MysqlSource,
    dst: MysqlDestination,
    plan: plan::Plan,
}

fn open(spec: &Spec) -> weftcheck_core::Result<Opened> {
    let mut src = MysqlSource::connect(&spec.source)?;
    let mut dst = MysqlDestination::connect(&spec.destination)?;
    let (s, d) = (src.discover()?, dst.discover()?);
    let plan = plan::compile(spec, &s, &d)?;
    Ok(Opened { src, dst, plan })
}

fn types_ddl(f: Flavor) -> String {
    let uuid = if f == Flavor::Mariadb { ", u UUID" } else { "" };
    format!(
        "CREATE TABLE t (id INT PRIMARY KEY, i8 TINYINT, u8 TINYINT UNSIGNED, i16 SMALLINT, i24 MEDIUMINT, \
         u32 INT UNSIGNED, i64 BIGINT, u64 BIGINT UNSIGNED, d DECIMAL(65,30), f FLOAT, g DOUBLE, \
         c CHAR(5), v VARCHAR(20), tx TEXT, bn BINARY(4), vb VARBINARY(10), bl BLOB, dt DATE, \
         dtm DATETIME(6), ts TIMESTAMP(6) NULL, tm TIME(6), yr YEAR, j JSON, e ENUM('new','it''s'), \
         s SET('a','b'){uuid}) ENGINE=InnoDB"
    )
}

fn types_rows(f: Flavor) -> String {
    let u = |v: &str| {
        if f == Flavor::Mariadb {
            format!(", {v}")
        } else {
            String::new()
        }
    };
    format!(
        "INSERT INTO t VALUES \
         (1, -128, 255, -32768, -8388608, 4294967295, -9223372036854775808, 18446744073709551615, \
          '-12345678901234567890123456789012345.123456789012345678901234567890', 0.5, 0.1, 'ab', 'zoë 🌍 ', \
          'tab\there', X'00010203', X'', X'FF00', '1000-01-01', '9999-12-31 23:59:59.999999', \
          '2038-01-19 03:14:07.999999', '24:00:00', 1901, '{{\"b\": [1, 2.5, \"x\"], \"a\": null}}', 'it''s', 'a,b'{}), \
         (2, 127, 0, 32767, 8388607, 0, 9223372036854775807, 0, 0, -3.25, -1e308, '', '', '', X'FFFFFFFF', \
          X'00', X'', '2024-02-29', '1000-01-01 00:00:00', '1970-01-01 00:00:01', '00:00:00.000001', 2155, \
          '[]', 'new', ''{}), \
         (3, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, \
          NULL, NULL, NULL, NULL, NULL, NULL, NULL{})",
        u("'0b1d6a5e-0c3a-4a3f-9d7e-8d1f0a2b3c4d'"),
        u("'00000000-0000-0000-0000-000000000000'"),
        u("NULL")
    )
}

const TYPES_SPEC: &str = "\n[run]\nbatch_size = 2\n[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\n\
    id = \"id\"\ni8 = \"i8\"\nu8 = \"u8\"\ni16 = \"i16\"\ni24 = \"i24\"\nu32 = \"u32\"\ni64 = \"i64\"\nu64 = \"u64\"\n\
    d = \"d\"\nf = \"f\"\ng = \"g\"\nc = \"c\"\nv = \"v\"\ntx = \"tx\"\nbn = \"bn\"\nvb = \"vb\"\nbl = \"bl\"\n\
    dt = \"dt\"\ndtm = \"dtm\"\nts = \"ts\"\ntm = \"tm\"\nyr = \"yr\"\nj = \"j\"\ne = \"e\"\ns = \"text(s)\"\n";

#[test]
fn every_supported_type_is_discovered_and_round_trips_exactly() {
    for my in servers() {
        let (src, dst) = (my.create_database("types_src"), my.create_database("types_dst"));
        my.exec_in(&src, &(types_ddl(my.flavor) + ";\n" + &types_rows(my.flavor)));
        my.exec_in(&dst, &types_ddl(my.flavor));
        let mut body = TYPES_SPEC.to_string();
        if my.flavor == Flavor::Mariadb {
            body.push_str("u = \"u\"\n");
        }
        let spec = spec_for(&my, &src, &dst, &body);
        let mut o = open(&spec).unwrap_or_else(|e| panic!("{}: open: {e:?}", my.flavor.name()));

        let t = &o.plan.targets[0].source;
        let ty = |n: &str| t.column(n).unwrap().ty.clone();
        assert_eq!(ty("i8"), C::Int { bits: 8 });
        assert_eq!(ty("i24"), C::Int { bits: 24 });
        assert!(t.column("u32").unwrap().unsigned);
        assert_eq!(
            ty("u64"),
            C::Decimal {
                precision: Some(20),
                scale: Some(0)
            }
        );
        assert_eq!(
            ty("d"),
            C::Decimal {
                precision: Some(65),
                scale: Some(30)
            }
        );
        assert_eq!(ty("f"), C::Float { bits: 32 });
        assert_eq!(
            ty("c"),
            C::Text {
                max_chars: Some(5),
                fixed: true
            }
        );
        assert_eq!(ty("dtm"), C::Timestamp);
        assert_eq!(ty("ts"), C::TimestampTz);
        assert_eq!(ty("tm"), C::Time);
        assert_eq!(
            ty("e"),
            C::Enum {
                labels: vec!["new".into(), "it's".into()]
            }
        );
        assert_eq!(ty("s"), C::Opaque);
        match my.flavor {
            Flavor::Mysql | Flavor::Tidb => assert_eq!(ty("j"), C::Json { binary: true }),
            Flavor::Mariadb => {
                assert_eq!(ty("j"), C::Json { binary: false });
                assert_eq!(ty("u"), C::Uuid);
            }
        }

        let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
        assert_eq!(r.targets[0].written, 3);
        let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
        assert_eq!(v.status, Status::Passed, "{}: {:#}", my.flavor.name(), v.report);
        // The ledger lives beside the data, and discovery does not show it.
        assert!(my.scalar_i64(&dst, "SELECT COUNT(*) FROM weftcheck_batches") >= 2);
        assert!(
            o.dst
                .discover()
                .unwrap()
                .tables
                .keys()
                .all(|k| !k.starts_with("weftcheck_"))
        );
    }
}

#[test]
fn passwords_are_required_and_never_shown() {
    for my in servers() {
        let db = my.create_database("auth");
        let mut spec = spec_for(
            &my,
            &db,
            &db,
            "[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\nid = \"id\"\n",
        );
        spec.source.password = Some(Secret::new("wrong-Secret-42"));
        let e = MysqlSource::connect(&spec.source)
            .err()
            .expect("a wrong password must fail");
        assert!(!e.message.contains("wrong-Secret-42"), "{}", e.message);
        assert!(!format!("{:?}", spec.source).contains("wrong-Secret-42"));
        assert!(e.message.contains("Access denied"), "{}", e.message);
    }
}

#[test]
fn sources_are_read_only_and_engines_must_match() {
    for my in servers() {
        let db = my.create_database("ro");
        let spec = spec_for(
            &my,
            &db,
            &db,
            "[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\nid = \"id\"\n",
        );
        let mut src = MysqlSource::connect(&spec.source).unwrap();
        // TiDB has no read-only sessions (docs/connectors/tidb.md): the source sends only SELECT statements.
        if my.flavor != Flavor::Tidb {
            assert_eq!(
                src.query_scalar("SELECT @@session.transaction_read_only").unwrap(),
                Value::Int(1)
            );
        }
        let mut other = spec.source.clone();
        other.engine = match my.flavor {
            Flavor::Mysql => weftcheck_core::model::Engine::Mariadb,
            Flavor::Mariadb | Flavor::Tidb => weftcheck_core::model::Engine::Mysql,
        };
        let e = MysqlSource::connect(&other).err().expect("engine mismatch");
        assert_eq!(e.kind, ErrorKind::Precondition);
        assert!(e.message.contains("server"), "{}", e.message);
    }
}

#[test]
fn values_the_column_cannot_hold_are_rejected_before_writing_and_non_innodb_tables_are_refused() {
    for my in servers() {
        let (src, dst) = (my.create_database("chk_src"), my.create_database("chk_dst"));
        my.exec_in(
            &src,
            "CREATE TABLE t (id INT PRIMARY KEY, n BIGINT NOT NULL, at DATETIME(6) NOT NULL) ENGINE=InnoDB;\n\
             INSERT INTO t VALUES (1, 5, '2024-01-01 00:00:00'), (2, 300, '2024-01-01 00:00:00'), \
             (3, 7, '2024-01-01 00:00:00.5')",
        );
        my.exec_in(
            &dst,
            "CREATE TABLE t (id INT PRIMARY KEY, n TINYINT UNSIGNED NOT NULL, at DATETIME NOT NULL) ENGINE=InnoDB;\n\
             CREATE TABLE m (id INT PRIMARY KEY) ENGINE=MyISAM",
        );
        let body = "[run]\non_row_error = \"reject\"\n[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\n\
                    id = \"id\"\nn = \"n\"\nat = \"at\"\n";
        let spec = spec_for(&my, &src, &dst, body);
        let mut o = open(&spec).unwrap_or_else(|e| panic!("{}: open: {e:?}", my.flavor.name()));
        let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
        assert_eq!((r.targets[0].written, r.targets[0].rejected), (1, 2));
        let rejects = o.dst.rejected_keys(&r.run_id, "t").unwrap();
        assert_eq!(rejects, vec![vec!["2".to_string()], vec!["3".to_string()]]);
        let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
        assert_eq!(v.status, Status::Passed, "{:#}", v.report);

        // TiDB accepts ENGINE=MyISAM and stores every table transactionally, so there is nothing to refuse.
        if my.flavor == Flavor::Tidb {
            continue;
        }
        let myisam = spec_for(
            &my,
            &src,
            &dst,
            "[[target]]\ntable = \"m\"\nfrom = \"t\"\nignore = [\"n\", \"at\"]\n[target.columns]\nid = \"id\"\n",
        );
        let e = open(&myisam).err().expect("MyISAM must be refused");
        assert!(e.diagnostics.iter().any(|d| d.code == "E120"), "{e:?}");
    }
}

#[test]
fn one_run_at_a_time_and_a_failed_batch_leaves_nothing_behind() {
    for my in servers() {
        let (src, dst) = (my.create_database("atom_src"), my.create_database("atom_dst"));
        my.exec_in(
            &src,
            "CREATE TABLE t (id INT PRIMARY KEY, n INT NOT NULL) ENGINE=InnoDB;\n\
             INSERT INTO t VALUES (1, 1), (2, 2), (3, -3), (4, 4)",
        );
        // The server refuses the third row: the batch holding it must commit nothing.
        my.exec_in(
            &dst,
            "CREATE TABLE t (id INT PRIMARY KEY, n INT NOT NULL, CONSTRAINT positive CHECK (n > 0)) ENGINE=InnoDB",
        );
        let body = "[run]\nbatch_size = 2\n[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\nid = \"id\"\nn = \"n\"\n";
        let spec = spec_for(&my, &src, &dst, body);

        let mut holder = MysqlDestination::connect(&spec.destination).unwrap();
        holder.lock().unwrap();
        let mut o = open(&spec).unwrap_or_else(|e| panic!("{}: open: {e:?}", my.flavor.name()));
        let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
        assert!(e.message.contains("another Weftcheck process"), "{}", e.message);
        drop(holder);

        let mut o = open(&spec).unwrap_or_else(|e| panic!("{}: open: {e:?}", my.flavor.name()));
        let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
        assert!(e.message.contains("positive"), "{}", e.message);
        assert_eq!(
            my.scalar_i64(&dst, "SELECT COUNT(*) FROM t"),
            2,
            "only the first batch committed"
        );
        assert_eq!(my.scalar_i64(&dst, "SELECT COUNT(*) FROM weftcheck_batches"), 1);
        drop(o);

        // Fix the data at the source of the problem and resume: the run continues after batch 1.
        my.exec_in(&dst, "ALTER TABLE t DROP CONSTRAINT positive");
        let mut o = open(&spec).unwrap_or_else(|e| panic!("{}: open: {e:?}", my.flavor.name()));
        let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
        assert!(r.resumed);
        assert_eq!(r.targets[0].written, 4);
        let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
        assert_eq!(v.status, Status::Passed, "{:#}", v.report);
    }
}

#[test]
fn tls_never_falls_back_to_plaintext() {
    for my in servers() {
        let db = my.create_database("tls");
        let mut spec = spec_for(
            &my,
            &db,
            &db,
            "[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\nid = \"id\"\n",
        );
        spec.source.tls = TlsMode::Require;
        let has_tls = my.scalar_i64(
            &db,
            match my.flavor {
                Flavor::Mysql => {
                    "SELECT COUNT(*) FROM performance_schema.global_status \
                     WHERE VARIABLE_NAME = 'Current_tls_cert' AND VARIABLE_VALUE <> ''"
                }
                Flavor::Mariadb | Flavor::Tidb => "SELECT @@have_ssl = 'YES'",
            },
        ) == 1;
        match MysqlSource::connect(&spec.source) {
            Ok(mut s) if has_tls => {
                eprintln!("{}: TLS available, checking require and verify-full", my.flavor.name());
                // TiDB has no status tables to read the cipher from; the verify-full refusal below shows the handshake.
                if my.flavor == Flavor::Tidb {
                    spec.source.tls = TlsMode::VerifyFull;
                    let e = MysqlSource::connect(&spec.source)
                        .err()
                        .expect("an untrusted certificate");
                    assert_eq!(e.kind, ErrorKind::Connection, "{}", e.message);
                    continue;
                }
                let v = s
                    .query_scalar(
                        "SELECT VARIABLE_VALUE FROM information_schema.SESSION_STATUS WHERE VARIABLE_NAME = 'Ssl_cipher'",
                    )
                    .unwrap_or_else(|_| {
                        s.query_scalar(
                            "SELECT VARIABLE_VALUE FROM performance_schema.session_status WHERE VARIABLE_NAME = 'Ssl_cipher'",
                        )
                        .unwrap()
                    });
                assert!(matches!(&v, Value::Text(c) if !c.is_empty()), "{v:?}");
                // The server's certificate is self-signed: verify-full must not trust it.
                spec.source.tls = TlsMode::VerifyFull;
                let e = MysqlSource::connect(&spec.source)
                    .err()
                    .expect("an untrusted certificate");
                assert_eq!(e.kind, ErrorKind::Connection, "{}", e.message);
            }
            Ok(_) => panic!("{}: tls = require connected to a server without TLS", my.flavor.name()),
            Err(e) if !has_tls => {
                eprintln!(
                    "{}: no TLS on this server, checking that require refuses",
                    my.flavor.name()
                );
                assert_eq!(e.kind, ErrorKind::Connection, "{}", e.message)
            }
            Err(e) => panic!("{}: {}", my.flavor.name(), e.message),
        }
    }
}
