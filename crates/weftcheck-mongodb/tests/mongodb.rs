//! The MongoDB connector against a real server (a single-node replica set; CI: the official Linux build): BSON types
//! round-trip exactly through the validator's columns and `document`; relational values BSON cannot hold are row
//! errors, never rounded; standalone servers, unvalidated destinations and mixed `_id` types are refused;
//! authentication, TLS without plaintext fallback, least-privilege users; the run lock, batch atomicity and resume;
//! snapshot reads; references checked with $lookup.

use bson::{Bson, Document, doc};
use weftcheck_core::adapter::{Destination, Source};
use weftcheck_core::events::NullSink;
use weftcheck_core::model::CanonicalType as C;
use weftcheck_core::spec::{self, Secret, Spec, TlsMode};
use weftcheck_core::verify::Status;
use weftcheck_core::{ErrorKind, plan, run, verify};
use weftcheck_mongodb::{MongoDestination, MongoSource};
use weftcheck_testkit::mongodb::{MongoServer, TEST_PASSWORD};

fn endpoint(m: &MongoServer, db: &str) -> String {
    format!("engine = \"mongodb\"\nurl = \"{}\"\ntls = \"disable\"\n", m.url(db))
}

fn load(text: &str) -> Spec {
    let mut s = spec::parse(text, None).unwrap_or_else(|e| panic!("{e:?}\n{text}"));
    for ep in [&mut s.source, &mut s.destination] {
        ep.password = Some(Secret::new(TEST_PASSWORD));
    }
    s
}

/// A spec needs a target; connection tests use only its endpoints.
const ONE_TARGET: &str =
    "[[target]]\ntable = \"t\"\nfrom = \"t\"\nignore = [\"document\"]\n[target.columns]\n_id = \"_id\"\n";

fn spec_for(m: &MongoServer, src: &str, dst: &str, body: &str) -> Spec {
    load(&format!(
        "version = 1\n[source]\n{}[destination]\n{}{body}",
        endpoint(m, src),
        endpoint(m, dst)
    ))
}

struct Opened<S> {
    src: S,
    dst: MongoDestination,
    plan: plan::Plan,
}

fn open<S: Source>(spec: &Spec, connect: impl Fn() -> weftcheck_core::Result<S>) -> weftcheck_core::Result<Opened<S>> {
    let mut src = connect()?;
    let mut dst = MongoDestination::connect(&spec.destination)?;
    let (s, d) = (src.discover()?, dst.discover()?);
    let plan = plan::compile(spec, &s, &d)?;
    Ok(Opened { src, dst, plan })
}

fn open_mongo(spec: &Spec) -> weftcheck_core::Result<Opened<MongoSource>> {
    open(spec, || MongoSource::connect(&spec.source))
}

/// A `create` command with a validator: `required` and `properties` as JSON.
fn create(coll: &str, required: &str, properties: &str, closed: bool) -> String {
    format!(
        r#"{{"create": "{coll}", "validator": {{"$jsonSchema": {{"bsonType": "object", "required": {required},
           "properties": {properties}{}}}}}}}"#,
        if closed {
            r#", "additionalProperties": false"#
        } else {
            ""
        }
    )
}

/// Documents compared field by field, nested objects too, ignoring field order (which Weftcheck does not keep).
fn sorted(d: &Document) -> Bson {
    fn walk(b: &Bson) -> Bson {
        match b {
            Bson::Document(d) => {
                let mut kv: Vec<(&String, &Bson)> = d.iter().collect();
                kv.sort_by_key(|(k, _)| *k);
                Bson::Document(kv.into_iter().map(|(k, v)| (k.clone(), walk(v))).collect())
            }
            Bson::Array(a) => Bson::Array(a.iter().map(walk).collect()),
            other => other.clone(),
        }
    }
    walk(&Bson::Document(d.clone()))
}

const TYPES: &str = r#"{"_id": {"bsonType": "objectId"}, "i": {"bsonType": "int"}, "l": {"bsonType": ["long", "null"]},
    "f": {"bsonType": "double"}, "d": {"bsonType": "decimal"}, "s": {"bsonType": "string"}, "b": {"bsonType": "bool"},
    "at": {"bsonType": "date"}, "o": {"bsonType": "objectId"}, "bin": {"bsonType": "binData"},
    "obj": {"bsonType": "object"}, "arr": {"bsonType": "array"}, "e": {"bsonType": "string", "enum": ["a", "b"]},
    "any": {"bsonType": ["int", "string"]}}"#;

const TYPES_DOCS: &str = r#"{"insert": "t", "documents": [
    {"_id": {"$oid": "65a1b2c3d4e5f60718293a01"}, "i": {"$numberInt": "-2147483648"},
     "l": {"$numberLong": "9223372036854775807"}, "f": {"$numberDouble": "-0.0"},
     "d": {"$numberDecimal": "1234567890123456789012345678901234"}, "s": "zoë 🌍 tab\there",
     "b": true, "at": {"$date": {"$numberLong": "-62135596800000"}}, "o": {"$oid": "65a1b2c3d4e5f60718293a4b"},
     "bin": {"$binary": {"base64": "AP8=", "subType": "00"}},
     "obj": {"z": {"$numberLong": "5"}, "when": {"$date": {"$numberLong": "0"}}, "a": [1.5, {"$numberDecimal": "0.10"}],
             "big": {"$numberLong": "3000000000"}, "whole": {"$numberDouble": "2.0"}},
     "arr": [], "e": "a", "any": "text",
     "extra": {"$numberLong": "7"}, "re": {"$regularExpression": {"pattern": "^a", "options": "i"}},
     "nested": {"deep": [{"$numberInt": "1"}, null, {"k": "v"}]}},
    {"_id": {"$oid": "65a1b2c3d4e5f60718293a02"}, "i": {"$numberInt": "0"}, "l": null},
    {"_id": {"$oid": "65a1b2c3d4e5f60718293a03"}, "i": {"$numberInt": "2147483647"}, "l": {"$numberLong": "-1"},
     "f": {"$numberDouble": "Infinity"}, "d": {"$numberDecimal": "NaN"}, "s": "", "b": false,
     "at": {"$date": {"$numberLong": "253402300799999"}}, "bin": {"$binary": {"base64": "", "subType": "00"}},
     "obj": {}, "arr": [{"$numberDouble": "0.25"}, "x"], "e": "b", "any": {"$numberInt": "5"}}
]}"#;

const ALL_COLUMNS: &str = "[target.columns]\n_id = \"_id\"\ni = \"i\"\nl = \"l\"\nf = \"f\"\nd = \"d\"\ns = \"s\"\nb = \"b\"\n\
    at = \"at\"\no = \"o\"\nbin = \"bin\"\nobj = \"obj\"\narr = \"arr\"\ne = \"e\"\nany = \"text(any)\"\ndocument = \"document\"\n";

#[test]
fn every_bson_type_is_discovered_and_round_trips_exactly() {
    let Some(m) = MongoServer::start() else { return };
    let (src, dst) = (m.create_database("types_src"), m.create_database("types_dst"));
    let ddl = create("t", r#"["_id", "i"]"#, TYPES, false);
    m.run(&src, &format!("[{ddl}, {TYPES_DOCS}]"));
    m.run(&dst, &format!("[{ddl}]"));
    let body = format!("[run]\nbatch_size = 2\n[[target]]\ntable = \"t\"\nfrom = \"t\"\n{ALL_COLUMNS}");
    let spec = spec_for(&m, &src, &dst, &body);
    let mut o = open_mongo(&spec).unwrap_or_else(|e| panic!("open: {e:?}"));

    let t = &o.plan.targets[0].source;
    let ty = |n: &str| t.column(n).unwrap().ty.clone();
    assert_eq!(ty("i"), C::Int { bits: 32 });
    assert_eq!(ty("l"), C::Int { bits: 64 });
    assert!(t.column("l").unwrap().nullable && !t.column("i").unwrap().nullable);
    assert_eq!(ty("at"), C::TimestampTz);
    assert_eq!(ty("obj"), C::Json { binary: true });
    assert_eq!(ty("any"), C::Opaque);
    assert_eq!(ty("document"), C::Json { binary: true });
    assert_eq!(t.primary_key, ["_id"]);

    let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(r.targets[0].written, 3);
    let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(v.status, Status::Passed, "{:#}", v.report);

    // MongoDB's own view: the same documents, every BSON type kept (a NULL field is written as an absent one).
    let (a, b) = (m.documents(&src, "t"), m.documents(&dst, "t"));
    let mut expected = a.clone();
    expected[1].remove("l");
    assert_eq!(
        expected.iter().map(sorted).collect::<Vec<_>>(),
        b.iter().map(sorted).collect::<Vec<_>>()
    );
    assert!(
        o.dst.discover().unwrap().tables.keys().all(|k| k == "t"),
        "ledger collections are not tables"
    );

    // A changed value is found.
    m.command(
        &dst,
        doc! { "update": "t", "updates": [{ "q": { "i": 0 }, "u": { "$set": { "i": 1 } } }] },
    );
    let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(v.status, Status::Failed, "{:#}", v.report);
}

#[test]
fn relational_values_bson_cannot_hold_are_row_errors() {
    let Some(m) = MongoServer::start() else { return };
    let dst = m.create_database("rel_dst");
    m.run(
        &dst,
        &format!(
            "[{}]",
            create(
                "t",
                r#"["_id"]"#,
                r#"{"_id": {"bsonType": "int"}, "j": {"bsonType": ["object", "null"]}, "at": {"bsonType": ["date", "null"]},
                    "dec": {"bsonType": ["decimal", "null"]}, "oid": {"bsonType": ["objectId", "null"]}}"#,
                true
            )
        ),
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("src.db");
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch(
            r#"CREATE TABLE t (id INTEGER PRIMARY KEY, j TEXT, at TEXT, dec TEXT, oid TEXT) STRICT;
            INSERT INTO t VALUES
              (1, '{"a": 1, "b": 3000000000, "c": 0.1, "d": [true, null], "e": {"$numberDecimal": "0.10"}}',
                  '2024-01-01 00:00:00.123', '1.50', '65a1b2c3d4e5f60718293a4b'),
              (2, '{"x": 0.10000000000000000555}', NULL, NULL, NULL),
              (3, NULL, '2024-01-01 00:00:00.123456', NULL, NULL),
              (4, NULL, NULL, '12345678901234567890123456789012345', NULL),
              (5, NULL, NULL, NULL, '65A1B2C3D4E5F60718293A4B'),
              (6, '{"$numberLong": "5"}', NULL, NULL, NULL),
              (7, NULL, NULL, NULL, NULL);"#,
        )
        .unwrap();
    let spec = load(&format!(
        "version = 1\n[source]\nengine = \"sqlite\"\npath = '{}'\n[destination]\n{}[run]\non_row_error = \"reject\"\n\
         [[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\n_id = \"id\"\nj = \"json(j)\"\n\
         at = \"assume_utc(timestamp(at))\"\ndec = \"decimal(dec)\"\noid = \"oid\"\n",
        file.display(),
        endpoint(&m, &dst)
    ));
    let mut o = open(&spec, || weftcheck_sqlite::SqliteSource::open(&spec.source)).unwrap_or_else(|e| panic!("{e:?}"));
    let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_or_else(|e| panic!("{e:?}"));
    // 2: no double holds the number; 3: dates keep milliseconds; 4: 35 digits; 5: ObjectIds are lowercase hex;
    // 6: a JSON object that is a long, not an object.
    assert_eq!((r.targets[0].written, r.targets[0].rejected), (2, 5));
    let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(v.status, Status::Passed, "{:#}", v.report);

    let d = &m.documents(&dst, "t")[0];
    let j = d.get_document("j").unwrap();
    assert_eq!(j.get("a"), Some(&Bson::Int32(1)));
    assert_eq!(j.get("b"), Some(&Bson::Int64(3_000_000_000)));
    assert_eq!(j.get("c"), Some(&Bson::Double(0.1)));
    assert!(matches!(j.get("e"), Some(Bson::Decimal128(_))));
    assert_eq!(d.get_datetime("at").unwrap().timestamp_millis(), 1_704_067_200_123);
    assert_eq!(d.get("dec").unwrap().to_string(), "1.50");
    assert!(m.documents(&dst, "t")[1].get("j").is_none(), "NULL is an absent field");
}

#[test]
fn standalone_servers_unvalidated_destinations_and_mixed_ids_are_refused() {
    let Some(m) = MongoServer::start() else { return };
    let (src, dst) = (m.create_database("ref_src"), m.create_database("ref_dst"));
    m.run(
        &src,
        r#"[{"insert": "mixed", "documents": [{"_id": 1}, {"_id": "one"}]}, {"insert": "plain", "documents": [{"_id": 1}]}]"#,
    );
    m.run(
        &dst,
        &format!(
            r#"[{{"create": "plain"}}, {}]"#,
            create("mixed", r#"["_id"]"#, r#"{"_id": {"bsonType": "int"}}"#, false)
        ),
    );
    // A destination collection without a validator: nothing declares its shape.
    let spec = spec_for(
        &m,
        &src,
        &dst,
        "[[target]]\ntable = \"plain\"\nfrom = \"plain\"\nignore = [\"document\"]\n[target.columns]\n_id = \"_id\"\n",
    );
    let e = open_mongo(&spec).err().expect("E121");
    assert!(e.diagnostics.iter().any(|d| d.code == "E121"), "{:?}", e.diagnostics);

    // _id values of two BSON types: a range query would skip one of them.
    let spec = spec_for(
        &m,
        &src,
        &dst,
        "[[target]]\ntable = \"mixed\"\nfrom = \"mixed\"\nignore = [\"document\"]\n[target.columns]\n_id = \"_id\"\n",
    );
    let mut o = open_mongo(&spec).unwrap_or_else(|e| panic!("{e:?}"));
    let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
    assert!(e.message.contains("more than one BSON type"), "{}", e.message);
    assert!(m.documents(&dst, "mixed").is_empty());

    // Regression: the check was cached from the copy, so an _id of another type added afterwards was outside every
    // range verification read, and the same process reported "passed". It is now checked inside the snapshot.
    // (its own destination database: the failed run above still holds the lease on dst)
    let late = m.create_database("late_dst");
    m.run(&src, r#"[{"insert": "late", "documents": [{"_id": 1}, {"_id": 2}]}]"#);
    m.run(
        &late,
        &format!(
            "[{}]",
            create("late", r#"["_id"]"#, r#"{"_id": {"bsonType": "int"}}"#, false)
        ),
    );
    let spec = spec_for(
        &m,
        &src,
        &late,
        "[[target]]\ntable = \"late\"\nfrom = \"late\"\nignore = [\"document\"]\n[target.columns]\n_id = \"_id\"\n",
    );
    let mut o = open_mongo(&spec).unwrap_or_else(|e| panic!("{e:?}"));
    let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    m.run(&src, r#"[{"insert": "late", "documents": [{"_id": "three"}]}]"#);
    match verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink) {
        Ok(v) => assert_ne!(v.status, Status::Passed, "{:#}", v.report),
        Err(e) => assert!(e.message.contains("more than one BSON type"), "{}", e.message),
    }

    // An embedded-document _id cannot bound a page (its field order is not kept): the planner refuses it as a key.
    m.run(
        &src,
        r#"[{"insert": "nested", "documents": [{"_id": {"b": 1, "a": 2}}]}]"#,
    );
    m.run(
        &late,
        &format!(
            "[{}]",
            create("nested", r#"["_id"]"#, r#"{"_id": {"bsonType": "object"}}"#, false)
        ),
    );
    let spec = spec_for(
        &m,
        &src,
        &late,
        "[[target]]\ntable = \"nested\"\nfrom = \"nested\"\nignore = [\"document\"]\n[target.columns]\n_id = \"_id\"\n",
    );
    let e = open_mongo(&spec).err().expect("an object _id is refused");
    assert!(e.diagnostics.iter().any(|d| d.code == "E107"), "{e:?}");
    assert!(m.documents(&late, "nested").is_empty());

    // Invariants are SQL: refused when the spec is read.
    let text = format!(
        "version = 1\n[source]\n{}[destination]\n{}[[target]]\ntable = \"plain\"\nfrom = \"plain\"\nignore = [\"document\"]\n\
         [target.columns]\n_id = \"_id\"\n[[invariant]]\nname = \"n\"\nsource = \"SELECT 1\"\ndestination = \"SELECT 1\"\n",
        endpoint(&m, &src),
        endpoint(&m, &dst)
    );
    let e = spec::parse(&text, None).unwrap_err();
    assert!(e.diagnostics.iter().any(|d| d.code == "E009"), "{:?}", e.diagnostics);
    drop(m);

    // A standalone server cannot run transactions or snapshot reads.
    let Some(alone) = MongoServer::standalone() else { return };
    let db = alone.create_database("alone");
    let spec = spec_for(&alone, &db, &db, ONE_TARGET);
    let e = MongoSource::connect(&spec.source).err().expect("standalone");
    assert_eq!(e.kind, ErrorKind::Precondition);
    assert!(e.message.contains("standalone"), "{}", e.message);
}

#[test]
fn passwords_are_never_shown_tls_never_falls_back_and_sources_need_only_read() {
    let Some(m) = MongoServer::start() else { return };
    let db = m.create_database("auth");
    m.run(&db, r#"[{"insert": "t", "documents": [{"_id": 1}]}]"#);
    let mut spec = spec_for(&m, &db, &db, ONE_TARGET);
    spec.source.password = Some(Secret::new("wrong-Secret-42"));
    let e = MongoSource::connect(&spec.source)
        .err()
        .expect("a wrong password must fail");
    assert!(!e.message.contains("wrong-Secret-42"), "{}", e.message);
    assert!(e.message.contains("authentication failed"), "{}", e.message);

    let mut spec = spec_for(&m, &db, &db, ONE_TARGET);
    spec.source.tls = TlsMode::Require;
    MongoSource::connect(&spec.source).expect("require: encrypted, certificate not verified");
    spec.source.tls = TlsMode::VerifyFull;
    spec.source.ca_file = Some(m.ca_file());
    MongoSource::connect(&spec.source).expect("verify-full with the server's CA");
    // Without the CA the certificate is untrusted: an error, never a plaintext retry.
    spec.source.ca_file = None;
    let e = MongoSource::connect(&spec.source)
        .err()
        .expect("an untrusted certificate");
    assert_eq!(e.kind, ErrorKind::Connection, "{}", e.message);

    // A source needs only the built-in read role.
    m.create_user(&db, "reader", "read");
    let text = format!(
        "version = 1\n[source]\nengine = \"mongodb\"\nurl = \"mongodb://reader@127.0.0.1:{}/{db}\"\ntls = \"disable\"\n\
         [destination]\n{}{ONE_TARGET}",
        m.port,
        endpoint(&m, &db)
    );
    let spec = load(&text);
    let mut s = MongoSource::connect(&spec.source).unwrap();
    assert!(s.discover().unwrap().tables.contains_key("t"));
}

#[test]
fn one_run_at_a_time_and_a_failed_batch_leaves_nothing_behind() {
    let Some(m) = MongoServer::start() else { return };
    let (src, dst) = (m.create_database("atom_src"), m.create_database("atom_dst"));
    let props = r#"{"_id": {"bsonType": "int"}, "n": {"bsonType": "int"}}"#;
    m.run(
        &src,
        &format!(
            r#"[{}, {{"insert": "t", "documents": [{{"_id": 1, "n": 1}}, {{"_id": 2, "n": 2}}, {{"_id": 3, "n": -3}}, {{"_id": 4, "n": 4}}]}}]"#,
            create("t", r#"["_id", "n"]"#, props, true)
        ),
    );
    let positive = r#"{"_id": {"bsonType": "int"}, "n": {"bsonType": "int", "minimum": 1}}"#;
    m.run(&dst, &format!("[{}]", create("t", r#"["_id", "n"]"#, positive, true)));
    let body =
        "[run]\nbatch_size = 2\n[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\n_id = \"_id\"\nn = \"n\"\n";
    let spec = spec_for(&m, &src, &dst, body);

    let mut holder = MongoDestination::connect(&spec.destination).unwrap();
    holder.lock().unwrap();
    let mut o = open_mongo(&spec).unwrap();
    let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
    assert!(e.message.contains("another Weftcheck process"), "{}", e.message);
    drop(holder);

    // The validator's minimum refuses row 3 when its batch commits: that batch is not written at all.
    let mut o = open_mongo(&spec).unwrap();
    let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
    assert!(e.message.contains("Document failed validation"), "{}", e.message);
    assert!(!e.message.contains("-3"), "no document values in errors: {}", e.message);
    assert_eq!(m.documents(&dst, "t").len(), 2, "only the first batch committed");
    assert_eq!(m.documents(&dst, "weftcheck_batches").len(), 1);
    drop(o);

    let validator = bson::Document::try_from(
        serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&format!(
            r#"{{"$jsonSchema": {{"bsonType": "object", "required": ["_id", "n"], "properties": {props}, "additionalProperties": false}}}}"#
        ))
        .unwrap(),
    )
    .unwrap();
    m.command(&dst, doc! { "collMod": "t", "validator": validator });
    let mut o = open_mongo(&spec).unwrap();
    let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert!(r.resumed);
    assert_eq!(r.targets[0].written, 4);
    let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(v.status, Status::Passed, "{:#}", v.report);
}

#[test]
fn reads_see_one_snapshot_and_references_are_checked() {
    let Some(m) = MongoServer::start() else { return };
    let (src, dst) = (m.create_database("snap_src"), m.create_database("snap_dst"));
    let id = r#"{"_id": {"bsonType": "int"}}"#;
    let child = r#"{"_id": {"bsonType": "int"}, "parent_id": {"bsonType": ["int", "null"]}}"#;
    let setup = format!(
        "[{}, {}]",
        create("parents", r#"["_id"]"#, id, true),
        create("children", r#"["_id"]"#, child, true)
    );
    m.run(&src, &setup);
    m.run(&dst, &setup);
    m.run(
        &src,
        r#"[{"insert": "parents", "documents": [{"_id": 1}, {"_id": 2}]},
            {"insert": "children", "documents": [{"_id": 10, "parent_id": 1}, {"_id": 11, "parent_id": null}]}]"#,
    );
    let body = "[[target]]\ntable = \"parents\"\nfrom = \"parents\"\n[target.columns]\n_id = \"_id\"\n\
                [[target]]\ntable = \"children\"\nfrom = \"children\"\n[target.columns]\n_id = \"_id\"\n\
                parent_id = \"ref('parents', parent_id)\"\n";
    let spec = spec_for(&m, &src, &dst, body);
    let mut o = open_mongo(&spec).unwrap();
    let r = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap();

    // A snapshot does not see a document inserted after it began.
    o.src.begin_snapshot().unwrap();
    let mut first = 0;
    o.src
        .scan(&o.plan.targets[0], None, None, &mut |_| {
            first += 1;
            Ok(())
        })
        .unwrap();
    m.run(&src, r#"[{"insert": "parents", "documents": [{"_id": 3}]}]"#);
    let mut second = 0;
    o.src
        .scan(&o.plan.targets[0], None, None, &mut |_| {
            second += 1;
            Ok(())
        })
        .unwrap();
    o.src.end_snapshot().unwrap();
    assert_eq!((first, second), (2, 2));

    // Every child's parent exists: $lookup finds none missing; one orphan is counted.
    let (parents, children) = (&o.plan.targets[0], &o.plan.targets[1]);
    o.dst.begin_snapshot().unwrap();
    let cols = ["parent_id".to_string()];
    assert_eq!(
        o.dst.dangling(children, &cols, parents, &["_id".to_string()]).unwrap(),
        0
    );
    o.dst.end_snapshot().unwrap();
    m.run(
        &dst,
        r#"[{"insert": "children", "documents": [{"_id": 12, "parent_id": 99}]}]"#,
    );
    o.dst.begin_snapshot().unwrap();
    assert_eq!(
        o.dst.dangling(children, &cols, parents, &["_id".to_string()]).unwrap(),
        1
    );
    o.dst.end_snapshot().unwrap();
    let v = verify::verify(&spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink).unwrap();
    assert_eq!(v.status, Status::Failed, "{:#}", v.report);
}
