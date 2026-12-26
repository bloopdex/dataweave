//! The SQL Server connector against a real server (CI: the SQL Server 2022 container): type discovery and exact
//! round trips, values SQL Server would alter refused before writing, values Weftcheck cannot hold refused when read,
//! identity columns, authentication, TLS without plaintext fallback, the run lock, batch atomicity and resume,
//! invariant queries.

use weftcheck_core::adapter::{Destination, Source};
use weftcheck_core::events::NullSink;
use weftcheck_core::model::CanonicalType as C;
use weftcheck_core::spec::{self, Secret, Spec, TlsMode};
use weftcheck_core::verify::Status;
use weftcheck_core::{ErrorKind, plan, run, verify};
use weftcheck_mssql::{MssqlDestination, MssqlSource};
use weftcheck_testkit::mssql::{MsServer, TEST_PASSWORD};

fn spec_for(ms: &MsServer, src: &str, dst: &str, body: &str) -> Spec {
    let text = format!(
        "version = 1\n[source]\nengine = \"sqlserver\"\nurl = \"{}\"\ntls = \"require\"\n\
         [destination]\nengine = \"sqlserver\"\nurl = \"{}\"\ntls = \"require\"\n{body}",
        ms.url(src),
        ms.url(dst)
    );
    let mut s = spec::parse(&text, None).unwrap_or_else(|e| panic!("{e:?}"));
    s.source.password = Some(Secret::new(TEST_PASSWORD));
    s.destination.password = Some(Secret::new(TEST_PASSWORD));
    s
}

struct Opened {
    src: MssqlSource,
    dst: MssqlDestination,
    plan: plan::Plan,
}

fn open(spec: &Spec) -> weftcheck_core::Result<Opened> {
    let mut src = MssqlSource::connect(&spec.source)?;
    let mut dst = MssqlDestination::connect(&spec.destination)?;
    let (s, d) = (src.discover()?, dst.discover()?);
    let plan = plan::compile(spec, &s, &d)?;
    Ok(Opened { src, dst, plan })
}

const TYPES_DDL: &str = "CREATE TABLE t (id int PRIMARY KEY, b bit, u8 tinyint, i16 smallint, i64 bigint, \
    d decimal(38,10), m money, sm smallmoney, r real, f float, c nchar(5), v nvarchar(20), vx nvarchar(max), \
    a varchar(30) COLLATE Latin1_General_CI_AS, bn binary(4), vb varbinary(10), bl varbinary(max), dt date, \
    t2 datetime2(6), t7 datetime2(7), dto datetimeoffset(6), dtm datetime, sdt smalldatetime, tm time(6), \
    g uniqueidentifier, x xml, xt nvarchar(max), total AS (i16 * 2), rv rowversion)";

const TYPES_ROWS: &str = "INSERT INTO t (id, b, u8, i16, i64, d, m, sm, r, f, c, v, vx, a, bn, vb, bl, dt, t2, t7, dto, \
    dtm, sdt, tm, g, x, xt) VALUES \
    (1, 1, 255, -32768, -9223372036854775808, -1234567890123456789012345678.1234567890, 922337203685477.5807, \
     -214748.3648, 0.5, 0.1, N'ab', N'zoë 🌍 ', REPLICATE(CAST(N'é' AS nvarchar(max)), 100000), 'plain ascii', \
     0x00010203, 0x, 0xFF00, '0001-01-01', '9999-12-31 23:59:59.999999', '2024-02-29 13:05:00.1234560', \
     '2024-06-01 12:00:00.000001 +02:00', '1753-01-01 00:00:00.003', '2079-06-06 23:59:00', '23:59:59.999999', \
     '0b1d6a5e-0c3a-4a3f-9d7e-8d1f0a2b3c4d', N'<a b=\"1\">x</a>', NULL), \
    (2, 0, 0, 32767, 9223372036854775807, 0, -922337203685477.5808, 0, -3.25, -1e308, N'', N'', N'', '', \
     0xFFFFFFFF, 0x00, 0x, '2024-02-29', '1970-01-01 00:00:00', '1970-01-01 00:00:00', \
     '1970-01-01 00:00:00 +00:00', '9999-12-31 23:59:59.997', '1900-01-01 00:00:00', '00:00:00', \
     '00000000-0000-0000-0000-000000000000', N'<e/>', NULL), \
    (3, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, \
     NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)";

const TYPES_SPEC: &str = "\n[run]\nbatch_size = 2\n[[target]]\ntable = \"t\"\nfrom = \"t\"\nignore = [\"total\", \"rv\", \"xt\"]\n\
    [target.columns]\nid = \"id\"\nb = \"b\"\nu8 = \"u8\"\ni16 = \"i16\"\ni64 = \"i64\"\nd = \"d\"\nm = \"m\"\nsm = \"sm\"\n\
    r = \"r\"\nf = \"f\"\nc = \"c\"\nv = \"v\"\nvx = \"vx\"\na = \"a\"\nbn = \"bn\"\nvb = \"vb\"\nbl = \"bl\"\ndt = \"dt\"\n\
    t2 = \"t2\"\nt7 = \"t7\"\ndto = \"dto\"\ndtm = \"dtm\"\nsdt = \"sdt\"\ntm = \"tm\"\ng = \"g\"\nxt = \"text(x)\"\n\
    \n[[invariant]]\nname = \"sum of bigints\"\nsource = \"SELECT SUM(CAST(i16 AS bigint)) FROM t\"\n\
    destination = \"SELECT SUM(CAST(i16 AS bigint)) FROM t\"\n";

#[test]
fn every_supported_type_is_discovered_and_round_trips_exactly() {
    let Some(ms) = MsServer::start() else { return };
    let (src, dst) = (ms.create_database("types_src"), ms.create_database("types_dst"));
    ms.exec(&src, &format!("{TYPES_DDL}; {TYPES_ROWS}"));
    ms.exec(&dst, TYPES_DDL);
    let spec = spec_for(&ms, &src, &dst, TYPES_SPEC);
    let mut o = open(&spec).unwrap_or_else(|e| panic!("open: {e:?}"));

    let t = &o.plan.targets[0].source;
    let ty = |n: &str| t.column(n).unwrap().ty.clone();
    assert_eq!(ty("b"), C::Bool);
    assert_eq!(ty("u8"), C::Int { bits: 8 });
    assert!(t.column("u8").unwrap().unsigned);
    assert_eq!(
        ty("m"),
        C::Decimal {
            precision: Some(19),
            scale: Some(4)
        }
    );
    assert_eq!(ty("r"), C::Float { bits: 32 });
    assert_eq!(
        ty("c"),
        C::Text {
            max_chars: Some(5),
            fixed: true
        }
    );
    assert_eq!(
        ty("v"),
        C::Text {
            max_chars: Some(20),
            fixed: false
        }
    );
    assert_eq!(ty("vx"), C::text());
    assert_eq!(ty("bn"), C::Bytes);
    assert_eq!(ty("t7"), C::Timestamp);
    assert_eq!(ty("dto"), C::TimestampTz);
    assert_eq!(ty("g"), C::Uuid);
    assert_eq!(ty("x"), C::Opaque);
    assert!(t.column("total").unwrap().generated);
    assert!(t.column("rv").unwrap().generated);
    assert_eq!(t.column("dtm").unwrap().fraction_digits, Some(3));

    let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(r.targets[0].written, 3);
    let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(v.status, Status::Passed, "{:#}", v.report);
    // The server's own view agrees: the 100 000-character value and the computed column arrived intact.
    assert_eq!(ms.scalar_i64(&dst, "SELECT LEN(vx) FROM t WHERE id = 1"), 100_000);
    assert_eq!(ms.scalar_i64(&dst, "SELECT total FROM t WHERE id = 2"), 65_534);
    assert_eq!(
        ms.scalar_i64(
            &dst,
            "SELECT COUNT(*) FROM t WHERE g = '0b1d6a5e-0c3a-4a3f-9d7e-8d1f0a2b3c4d' AND xt = N'<a b=\"1\">x</a>'"
        ),
        1
    );
    assert!(ms.scalar_i64(&dst, "SELECT COUNT(*) FROM weftcheck.batches") >= 2);
    assert!(
        o.dst.discover().unwrap().tables.keys().all(|k| k == "t"),
        "the ledger is in its own schema"
    );

    // A changed value is found.
    ms.exec(&dst, "UPDATE t SET d = d + 0.0000000001 WHERE id = 1");
    let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(v.status, Status::Failed, "{:#}", v.report);
}

#[test]
fn values_sql_server_would_alter_are_refused_before_writing() {
    let Some(ms) = MsServer::start() else { return };
    let (src, dst) = (ms.create_database("chk_src"), ms.create_database("chk_dst"));
    ms.exec(
        &src,
        "CREATE TABLE t (id int PRIMARY KEY, n nvarchar(10), a nvarchar(10), at datetime2(3), b varbinary(4)); \
         INSERT INTO t VALUES (1, N'ok', N'ok', '2024-01-01 00:00:00.003', 0x01020304), \
         (2, N'🌍🌍🌍', N'ok', '2024-01-01', 0x01020304), \
         (3, N'ok', N'é', '2024-01-01', 0x01020304), \
         (4, N'ok', N'ok', '2024-01-01 00:00:00.001', 0x01020304), \
         (5, N'ok', N'ok', '2024-01-01', 0x0102)",
    );
    ms.exec(
        &dst,
        "CREATE TABLE t (id int PRIMARY KEY, n nvarchar(5), a varchar(10) COLLATE Latin1_General_CI_AS, \
         at datetime, b binary(4))",
    );
    let body = "[run]\non_row_error = \"reject\"\n[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\n\
                id = \"id\"\nn = \"n\"\na = \"a\"\nat = \"at\"\nb = \"b\"\n";
    let spec = spec_for(&ms, &src, &dst, body);
    let mut o = open(&spec).unwrap_or_else(|e| panic!("open: {e:?}"));
    let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    // 2: six UTF-16 units in nvarchar(5); 3: é in a Latin-1 varchar would be kept, but non-ASCII is refused unless
    // the collation is UTF-8; 4: .001 is not a datetime tick; 5: binary(4) would pad.
    assert_eq!((r.targets[0].written, r.targets[0].rejected), (1, 4));
    let rejects = o.dst.rejected_keys(&r.run_id, "t").unwrap();
    assert_eq!(rejects.len(), 4);
    let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(v.status, Status::Passed, "{:#}", v.report);
}

#[test]
fn sub_microsecond_values_stop_the_run_instead_of_rounding() {
    let Some(ms) = MsServer::start() else { return };
    let (src, dst) = (ms.create_database("ns_src"), ms.create_database("ns_dst"));
    let ddl = "CREATE TABLE t (id int PRIMARY KEY, at datetime2(7))";
    ms.exec(
        &src,
        &format!("{ddl}; INSERT INTO t VALUES (1, '2024-01-01 00:00:00.1234567')"),
    );
    ms.exec(&dst, ddl);
    let spec = spec_for(
        &ms,
        &src,
        &dst,
        "[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\nid = \"id\"\nat = \"at\"\n",
    );
    let mut o = open(&spec).unwrap();
    let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
    assert!(e.message.contains("sub-microsecond"), "{}", e.message);
    assert_eq!(ms.scalar_i64(&dst, "SELECT COUNT(*) FROM t"), 0);
}

#[test]
fn identity_columns_keep_their_values() {
    let Some(ms) = MsServer::start() else { return };
    let (src, dst) = (ms.create_database("id_src"), ms.create_database("id_dst"));
    ms.exec(
        &src,
        "CREATE TABLE t (id int IDENTITY PRIMARY KEY, n nvarchar(10)); INSERT INTO t (n) VALUES (N'a'), (N'b'); \
         DELETE FROM t WHERE id = 1; INSERT INTO t (n) VALUES (N'c')",
    );
    // SET IDENTITY_INSERT needs ALTER on the table: granted on this table only.
    ms.exec(
        &dst,
        "CREATE TABLE t (id int IDENTITY PRIMARY KEY, n nvarchar(10)); GRANT ALTER ON dbo.t TO weft",
    );
    let spec = spec_for(
        &ms,
        &src,
        &dst,
        "[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\nid = \"id\"\nn = \"n\"\n",
    );
    let mut o = open(&spec).unwrap();
    assert!(o.plan.targets[0].overriding_system_value);
    run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(ms.scalar_i64(&dst, "SELECT SUM(id) FROM t"), 2 + 3);
    // IDENTITY_INSERT was switched off again: the server numbers the next row itself.
    ms.exec(&dst, "INSERT INTO t (n) VALUES (N'd')");
    assert_eq!(ms.scalar_i64(&dst, "SELECT MAX(id) FROM t"), 4);
}

#[test]
fn passwords_are_required_and_never_shown_and_tls_never_falls_back() {
    let Some(ms) = MsServer::start() else { return };
    let db = ms.create_database("auth");
    let body = "[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\nid = \"id\"\n";
    let mut spec = spec_for(&ms, &db, &db, body);
    spec.source.password = Some(Secret::new("wrong-Secret-42"));
    let e = MssqlSource::connect(&spec.source)
        .err()
        .expect("a wrong password must fail");
    assert!(!e.message.contains("wrong-Secret-42"), "{}", e.message);
    assert!(e.message.contains("Login failed"), "{}", e.message);

    let mut spec = spec_for(&ms, &db, &db, body);
    spec.source.tls = TlsMode::Require;
    MssqlSource::connect(&spec.source).expect("require: encrypted, certificate not verified");
    spec.source.tls = TlsMode::Disable;
    MssqlSource::connect(&spec.source).expect("disable: the server does not force encryption");
    // The container's certificate is self-signed: verify-full must not trust it, and must not fall back.
    spec.source.tls = TlsMode::VerifyFull;
    let e = MssqlSource::connect(&spec.source)
        .err()
        .expect("an untrusted certificate");
    assert_eq!(e.kind, ErrorKind::Connection, "{}", e.message);
}

#[test]
fn one_run_at_a_time_and_a_failed_batch_leaves_nothing_behind() {
    let Some(ms) = MsServer::start() else { return };
    let (src, dst) = (ms.create_database("atom_src"), ms.create_database("atom_dst"));
    ms.exec(
        &src,
        "CREATE TABLE t (id int PRIMARY KEY, n int NOT NULL); INSERT INTO t VALUES (1, 1), (2, 2), (3, -3), (4, 4)",
    );
    ms.exec(
        &dst,
        "CREATE TABLE t (id int PRIMARY KEY, n int NOT NULL, CONSTRAINT positive CHECK (n > 0))",
    );
    let body =
        "[run]\nbatch_size = 2\n[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\nid = \"id\"\nn = \"n\"\n";
    let spec = spec_for(&ms, &src, &dst, body);

    let mut holder = MssqlDestination::connect(&spec.destination).unwrap();
    holder.lock().unwrap();
    let mut o = open(&spec).unwrap();
    let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
    assert!(e.message.contains("another Weftcheck process"), "{}", e.message);
    drop(holder);

    let mut o = open(&spec).unwrap();
    let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
    assert!(e.message.contains("positive"), "{}", e.message);
    assert_eq!(
        ms.scalar_i64(&dst, "SELECT COUNT(*) FROM t"),
        2,
        "only the first batch committed"
    );
    assert_eq!(ms.scalar_i64(&dst, "SELECT COUNT(*) FROM weftcheck.batches"), 1);
    drop(o);

    ms.exec(&dst, "ALTER TABLE t DROP CONSTRAINT positive");
    let mut o = open(&spec).unwrap();
    let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert!(r.resumed);
    assert_eq!(r.targets[0].written, 4);
    let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(v.status, Status::Passed, "{:#}", v.report);
}

#[test]
fn verification_needs_snapshot_isolation_and_says_so() {
    let Some(ms) = MsServer::start() else { return };
    let (src, dst) = (ms.create_database("snap_src"), ms.create_database("snap_dst"));
    let ddl = "CREATE TABLE t (id int PRIMARY KEY)";
    ms.exec(&src, &format!("{ddl}; INSERT INTO t VALUES (1)"));
    ms.exec(&dst, ddl);
    ms.exec(
        "master",
        &format!("ALTER DATABASE [{src}] SET ALLOW_SNAPSHOT_ISOLATION OFF"),
    );
    let spec = spec_for(
        &ms,
        &src,
        &dst,
        "[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\nid = \"id\"\n",
    );
    let mut o = open(&spec).unwrap();
    let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    let e = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
    assert!(
        e.hint.as_deref().unwrap_or("").contains("ALLOW_SNAPSHOT_ISOLATION"),
        "{e:?}"
    );
}
