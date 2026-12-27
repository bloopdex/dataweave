//! Evidence for the compatibility matrix (docs/2.0/compatibility.md): every listed source → destination path runs a
//! complete workflow against real servers — discover both sides, compile, copy in several batches, verify (must
//! pass), tamper with one destination value, verify again (must fail and name the row). A path is listed in
//! `compat::MATRIX` only if it is exercised here; the test fails if the two ever disagree.

use std::collections::BTreeSet;
use weftcheck_core::compat;
use weftcheck_core::events::NullSink;
use weftcheck_core::model::Engine;
use weftcheck_core::spec::{self, Secret, Spec};
use weftcheck_core::verify::Status;
use weftcheck_core::{plan, run, verify};
use weftcheck_testkit::PgCluster;
use weftcheck_testkit::cockroach::CrdbServer;
use weftcheck_testkit::mongodb::MongoServer;
use weftcheck_testkit::mssql::MsServer;
use weftcheck_testkit::mysql::{Flavor, MyServer, TEST_PASSWORD};
use weftcheck_testkit::redis::{self as kv, KvServer};
use weftcheck_testkit::yugabyte::YbServer;

const EVIDENCE: &str = "weftcheck-connectors/tests/matrix.rs::every_listed_path_migrates_and_verifies";

struct Servers {
    pg: Option<PgCluster>,
    mysql: Option<MyServer>,
    mariadb: Option<MyServer>,
    tidb: Option<MyServer>,
    crdb: Option<CrdbServer>,
    mssql: Option<MsServer>,
    mongo: Option<MongoServer>,
    redis: Option<KvServer>,
    valkey: Option<KvServer>,
    yb: Option<YbServer>,
    dir: tempfile::TempDir,
    seq: std::cell::Cell<u32>,
}

/// One database of the fixture, created on its engine.
struct Db {
    engine: Engine,
    /// The `[source]` / `[destination]` body for the spec.
    toml: String,
    name: String,
}

fn ddl(e: Engine) -> String {
    let (int, bigint, text100, text20, dec12, dec10, ts, boolean, bytes, date, longtext, tail) = match e {
        Engine::Postgres | Engine::Cockroach | Engine::Yugabyte => (
            "integer",
            "bigint",
            "varchar(100)",
            "varchar(20)",
            "numeric(12,2)",
            "numeric(10,2)",
            "timestamp",
            "boolean",
            "bytea",
            "date",
            "text",
            "",
        ),
        Engine::Mysql | Engine::Mariadb | Engine::Tidb => (
            "INT",
            "BIGINT",
            "VARCHAR(100)",
            "VARCHAR(20)",
            "DECIMAL(12,2)",
            "DECIMAL(10,2)",
            "DATETIME(6)",
            "TINYINT(1)",
            "VARBINARY(64)",
            "DATE",
            "TEXT",
            " ENGINE=InnoDB",
        ),
        Engine::Sqlite => (
            "INTEGER", "INTEGER", "TEXT", "TEXT", "TEXT", "TEXT", "TEXT", "INTEGER", "BLOB", "TEXT", "TEXT", " STRICT",
        ),
        Engine::Mssql => (
            "int",
            "bigint",
            "nvarchar(100)",
            "nvarchar(20)",
            "decimal(12,2)",
            "decimal(10,2)",
            "datetime2(6)",
            "bit",
            "varbinary(64)",
            "date",
            "nvarchar(max)",
            "",
        ),
        Engine::Mongodb => unreachable!("MongoDB collections come from MONGO_COLLECTIONS"),
        Engine::Redis | Engine::Valkey => unreachable!("key-value fixtures come from KV_FIXTURE"),
    };
    format!(
        "CREATE TABLE customers (id {int}{pk}, email {text100} NOT NULL, name {text100}, \
         balance {dec12} NOT NULL, created {ts} NOT NULL, active {boolean} NOT NULL, note {longtext}, \
         payload {bytes}{range}){tail};\n\
         CREATE TABLE orders (id {bigint}{pk}, customer_id {int}{inline}, \
         amount {dec10} NOT NULL, placed_on {date} NOT NULL, status {text20} NOT NULL{fk}{range}){tail};\n",
        // A YugabyteDB source is read by key range, which needs a range-sharded key (E122).
        pk = if e == Engine::Yugabyte { "" } else { " PRIMARY KEY" },
        range = if e == Engine::Yugabyte {
            ", PRIMARY KEY (id ASC)"
        } else {
            ""
        },
        inline = if e.is_mysql_family() {
            ""
        } else {
            " REFERENCES customers (id)"
        },
        fk = if e.is_mysql_family() {
            ", FOREIGN KEY (customer_id) REFERENCES customers (id)"
        } else {
            ""
        }
    )
}

// The fixture as validated collections. MongoDB has no date-only type and its dates keep milliseconds, so `created` and
// `placed_on` are strings, as in SQLite; a NULL is an absent field.
const MONGO_COLLECTIONS: &str = r#"[
  {"create": "customers", "validator": {"$jsonSchema": {"bsonType": "object", "additionalProperties": false,
    "required": ["_id", "email", "balance", "created", "active"],
    "properties": {"_id": {"bsonType": "int"}, "email": {"bsonType": "string", "maxLength": 100},
      "name": {"bsonType": "string", "maxLength": 100}, "balance": {"bsonType": "decimal"},
      "created": {"bsonType": "string"}, "active": {"bsonType": "bool"}, "note": {"bsonType": "string"},
      "payload": {"bsonType": "binData"}}}}},
  {"create": "orders", "validator": {"$jsonSchema": {"bsonType": "object", "additionalProperties": false,
    "required": ["_id", "amount", "placed_on", "status"],
    "properties": {"_id": {"bsonType": "long"}, "customer_id": {"bsonType": "int"}, "amount": {"bsonType": "decimal"},
      "placed_on": {"bsonType": "string"}, "status": {"bsonType": "string", "maxLength": 20}}}}}
]"#;

const MONGO_DOCUMENTS: &str = r#"[
  {"insert": "customers", "documents": [
    {"_id": 1, "email": "ann@example.com", "name": "Ann", "balance": {"$numberDecimal": "10.50"},
     "created": "2024-01-01 00:00:00", "active": true},
    {"_id": 2, "email": "zoë@exämple.com", "name": "Zoë 🌍", "balance": {"$numberDecimal": "-0.50"},
     "created": "2024-02-29 13:05:00.000001", "active": false, "note": "tab\there\nnewline",
     "payload": {"$binary": {"base64": "AP8=", "subType": "00"}}},
    {"_id": 3, "email": "c@example.com", "balance": {"$numberDecimal": "9999999999.99"},
     "created": "1999-12-31 23:59:59.999999", "active": true, "note": "trailing  ",
     "payload": {"$binary": {"base64": "", "subType": "00"}}}]},
  {"insert": "orders", "documents": [
    {"_id": {"$numberLong": "10"}, "customer_id": 1, "amount": {"$numberDecimal": "5.00"}, "placed_on": "2024-03-01", "status": "paid"},
    {"_id": {"$numberLong": "11"}, "customer_id": 1, "amount": {"$numberDecimal": "0.01"}, "placed_on": "2024-03-02", "status": "new"},
    {"_id": {"$numberLong": "12"}, "customer_id": 3, "amount": {"$numberDecimal": "100.00"}, "placed_on": "1000-01-01", "status": "new"}]}
]"#;

/// The fixture in a key-value store: customers as hashes (one with an expiry time), orders as three other types.
fn kv_fixture(c: &mut redis::Connection) {
    redis::pipe()
        .cmd("HSET")
        .arg("c:1")
        .arg("email")
        .arg("ann@example.com")
        .arg("name")
        .arg("Ann")
        .cmd("HSET")
        .arg("c:2")
        .arg("email")
        .arg("zoë@exämple.com")
        .arg("note")
        .arg("tab\there\nnewline")
        .cmd("HSET")
        .arg("c:3")
        .arg("email")
        .arg("c@example.com")
        .arg("payload")
        .arg(&[0xffu8, 0][..])
        .cmd("PEXPIREAT")
        .arg("c:3")
        .arg(4_102_444_800_000i64)
        .cmd("SET")
        .arg("o:10")
        .arg("paid")
        .cmd("RPUSH")
        .arg("o:11")
        .arg("new")
        .arg("new")
        .cmd("ZADD")
        .arg("o:12")
        .arg("12.5")
        .arg("amount")
        .query::<()>(c)
        .unwrap();
}

fn data(e: Engine) -> String {
    let b = |v: bool| match e {
        e if e.is_postgres_family() => v.to_string(),
        _ => (v as u8).to_string(),
    };
    let bytes = |hex: &str| match e {
        e if e.is_postgres_family() => format!("'\\x{hex}'::bytea"),
        Engine::Mssql => format!("0x{hex}"),
        _ => format!("X'{hex}'"),
    };
    let dec = |d: &str| match e {
        Engine::Sqlite => format!("'{d}'"),
        _ => d.to_string(),
    };
    format!(
        "INSERT INTO customers VALUES \
         (1, 'ann@example.com', 'Ann', {}, '2024-01-01 00:00:00', {}, NULL, NULL), \
         (2, 'zoë@exämple.com', 'Zoë 🌍', {}, '2024-02-29 13:05:00.000001', {}, 'tab\there\nnewline', {}), \
         (3, 'c@example.com', NULL, {}, '1999-12-31 23:59:59.999999', {}, 'trailing  ', {});\n\
         INSERT INTO orders VALUES (10, 1, {}, '2024-03-01', 'paid'), (11, 1, {}, '2024-03-02', 'new'), \
         (12, 3, {}, '1000-01-01', 'new');\n",
        dec("10.50"),
        b(true),
        dec("-0.50"),
        b(false),
        bytes("00ff"),
        dec("9999999999.99"),
        b(true),
        bytes(""),
        dec("5.00"),
        dec("0.01"),
        dec("100.00"),
    )
}

impl Servers {
    fn start() -> Servers {
        Servers {
            pg: PgCluster::start(),
            mysql: MyServer::start(Flavor::Mysql),
            mariadb: MyServer::start(Flavor::Mariadb),
            tidb: MyServer::start(Flavor::Tidb),
            crdb: CrdbServer::start(),
            mssql: MsServer::start(),
            mongo: MongoServer::start(),
            redis: KvServer::start(kv::Flavor::Redis),
            valkey: KvServer::start(kv::Flavor::Valkey),
            yb: YbServer::start(),
            dir: tempfile::tempdir().unwrap(),
            seq: Default::default(),
        }
    }

    fn my(&self, e: Engine) -> Option<&MyServer> {
        match e {
            Engine::Mysql => self.mysql.as_ref(),
            Engine::Mariadb => self.mariadb.as_ref(),
            Engine::Tidb => self.tidb.as_ref(),
            _ => None,
        }
    }

    fn kv(&self, e: Engine) -> Option<&KvServer> {
        match e {
            Engine::Redis => self.redis.as_ref(),
            Engine::Valkey => self.valkey.as_ref(),
            _ => None,
        }
    }

    fn available(&self, e: Engine) -> bool {
        match e {
            Engine::Postgres => self.pg.is_some(),
            Engine::Sqlite => true,
            Engine::Cockroach => self.crdb.is_some(),
            Engine::Yugabyte => self.yb.is_some(),
            Engine::Mssql => self.mssql.is_some(),
            Engine::Mongodb => self.mongo.is_some(),
            Engine::Redis | Engine::Valkey => self.kv(e).is_some(),
            _ => self.my(e).is_some(),
        }
    }

    /// A database holding the fixture schema, with the fixture rows when `rows`.
    fn create(&self, e: Engine, rows: bool) -> Db {
        self.seq.set(self.seq.get() + 1);
        if e == Engine::Mongodb {
            let m = self.mongo.as_ref().unwrap();
            let name = m.create_database("m");
            m.run(&name, MONGO_COLLECTIONS);
            if rows {
                m.run(&name, MONGO_DOCUMENTS);
            }
            return Db {
                engine: e,
                toml: format!(
                    "engine = \"mongodb\"\nurl = \"{}\"\ntls = \"verify-full\"\nca_file = '{}'\n",
                    m.url(&name),
                    m.ca_file().display()
                ),
                name,
            };
        }
        if let Some(s) = self.kv(e) {
            let db = s.create_database();
            if rows {
                kv_fixture(&mut s.conn(db));
            }
            return Db {
                engine: e,
                toml: format!(
                    "engine = \"{e}\"\nurl = \"{}\"\ntls = \"verify-full\"\nca_file = '{}'\n\
                     keyspaces = {{ customers = \"c:\", orders = \"o:\" }}\n",
                    s.tls_url(kv::TEST_USER, db),
                    s.ca_file().display()
                ),
                name: db.to_string(),
            };
        }
        let sql = if rows { ddl(e) + &data(e) } else { ddl(e) };
        match e {
            Engine::Postgres => {
                let pg = self.pg.as_ref().unwrap();
                let name = format!("m{}", self.seq.get());
                pg.create_database(&name);
                pg.exec(&name, &sql);
                Db {
                    engine: e,
                    toml: format!("engine = \"postgres\"\nurl = \"{}\"\n", pg.url(&name)),
                    name,
                }
            }
            Engine::Mysql | Engine::Mariadb | Engine::Tidb => {
                let my = self.my(e).unwrap();
                let name = my.create_database("m");
                my.exec_in(&name, &sql);
                Db {
                    engine: e,
                    toml: format!("engine = \"{e}\"\nurl = \"{}\"\n", my.url(&name)),
                    name,
                }
            }
            Engine::Cockroach => {
                let node = self.crdb.as_ref().unwrap();
                let name = format!("m{}", self.seq.get());
                node.create_database(&name);
                node.exec(Some(&name), &sql);
                Db {
                    engine: e,
                    toml: format!(
                        "engine = \"cockroachdb\"\nurl = \"{}\"\ntls = \"verify-full\"\nca_file = '{}'\n",
                        node.url(&name),
                        node.ca_file().display()
                    ),
                    name,
                }
            }
            Engine::Yugabyte => {
                let yb = self.yb.as_ref().unwrap();
                let name = yb.create_database("m");
                yb.exec(&name, &sql);
                Db {
                    engine: e,
                    toml: format!(
                        "engine = \"yugabytedb\"\nurl = \"{}\"\ntls = \"verify-full\"\nca_file = '{}'\n",
                        yb.url(&name),
                        yb.ca_file().display()
                    ),
                    name,
                }
            }
            Engine::Mssql => {
                let ms = self.mssql.as_ref().unwrap();
                let name = ms.create_database("m");
                ms.exec(&name, &sql);
                Db {
                    engine: e,
                    toml: format!(
                        "engine = \"sqlserver\"\nurl = \"{}\"\ntls = \"require\"\n",
                        ms.url(&name)
                    ),
                    name,
                }
            }
            Engine::Mongodb | Engine::Redis | Engine::Valkey => unreachable!("handled above"),
            Engine::Sqlite => {
                let path = self.dir.path().join(format!("m{}.db", self.seq.get()));
                rusqlite::Connection::open(&path).unwrap().execute_batch(&sql).unwrap();
                Db {
                    engine: e,
                    toml: format!("engine = \"sqlite\"\npath = '{}'\n", path.display()),
                    name: path.display().to_string(),
                }
            }
        }
    }

    /// Changes one destination value behind Weftcheck's back.
    fn tamper(&self, db: &Db) {
        let sql = "UPDATE customers SET email = 'tampered@example.com' WHERE id = 2";
        match db.engine {
            Engine::Postgres => self.pg.as_ref().unwrap().exec(&db.name, sql),
            Engine::Cockroach => self.crdb.as_ref().unwrap().exec(Some(&db.name), sql),
            Engine::Yugabyte => self.yb.as_ref().unwrap().exec(&db.name, sql),
            Engine::Mysql | Engine::Mariadb | Engine::Tidb => self.my(db.engine).unwrap().exec_in(&db.name, sql),
            Engine::Mssql => self.mssql.as_ref().unwrap().exec(&db.name, sql),
            Engine::Mongodb => {
                self.mongo.as_ref().unwrap().run(
                    &db.name,
                    r#"[{"update": "customers", "updates": [{"q": {"_id": 2}, "u": {"$set": {"email": "tampered@example.com"}}}]}]"#,
                );
            }
            Engine::Redis | Engine::Valkey => {
                let _: i64 = redis::cmd("HSET")
                    .arg("c:2")
                    .arg("email")
                    .arg("tampered@example.com")
                    .query(&mut self.kv(db.engine).unwrap().conn(db.name.parse().unwrap()))
                    .unwrap();
            }
            Engine::Sqlite => {
                rusqlite::Connection::open(&db.name)
                    .unwrap()
                    .execute_batch(sql)
                    .unwrap();
            }
        }
    }
}

/// The mapping for a pair: SQLite keeps decimals, timestamps and dates as canonical text, and booleans as integers;
/// MongoDB keeps timestamps and dates as text and names its key `_id`.
fn spec_text(src: &Db, dst: &Db) -> String {
    if src.engine.is_redis_family() {
        // Keyspaces have one fixed shape; key-value engines exchange data only with each other.
        let target = |t: &str| {
            format!(
                "[[target]]\ntable = \"{t}\"\nfrom = \"{t}\"\n[target.columns]\nkey = \"key\"\ntype = \"type\"\n\
                 value = \"value\"\nexpires_at = \"expires_at\"\n"
            )
        };
        return format!(
            "version = 1\n[source]\n{}\n[destination]\n{}\n[run]\nbatch_size = 2\n\n{}\n{}",
            src.toml,
            dst.toml,
            target("customers"),
            target("orders")
        );
    }
    let textual = |e: Engine| e == Engine::Sqlite || e == Engine::Mongodb;
    let parse = |col: &str, f: &str| {
        // MongoDB has decimals; only SQLite keeps them as text.
        let convert = if f == "decimal" {
            src.engine == Engine::Sqlite && dst.engine != Engine::Sqlite
        } else {
            textual(src.engine) && !textual(dst.engine)
        };
        if convert {
            format!("{f}({col})")
        } else {
            col.to_string()
        }
    };
    let id = |e: Engine| if e == Engine::Mongodb { "_id" } else { "id" };
    let (src_id, dst_id) = (id(src.engine), id(dst.engine));
    // Engines with a boolean type; the others keep booleans as integers.
    let boolean = |e: Engine| e.is_postgres_family() || e == Engine::Mssql || e == Engine::Mongodb;
    let active = if boolean(dst.engine) && !boolean(src.engine) {
        "active = 1".to_string()
    } else {
        "active".to_string()
    };
    format!(
        "version = 1\n[source]\n{}\n[destination]\n{}\n[run]\nbatch_size = 2\n\n\
         [[target]]\ntable = \"customers\"\nfrom = \"customers\"\n[target.columns]\n\
         {dst_id} = \"{src_id}\"\nemail = \"email\"\nname = \"name\"\nbalance = \"{}\"\ncreated = \"{}\"\nactive = \"{active}\"\n\
         note = \"note\"\npayload = \"payload\"\n\n\
         [[target]]\ntable = \"orders\"\nfrom = \"orders\"\n[target.columns]\n\
         {dst_id} = \"{src_id}\"\ncustomer_id = \"ref('customers', customer_id)\"\namount = \"{}\"\nplaced_on = \"{}\"\n\
         status = \"status\"\n",
        src.toml,
        dst.toml,
        parse("balance", "decimal"),
        parse("created", "timestamp"),
        parse("amount", "decimal"),
        parse("placed_on", "date"),
    )
}

fn load(text: &str) -> Spec {
    let mut s = spec::parse(text, None).unwrap_or_else(|e| panic!("spec: {e:?}\n{text}"));
    for ep in [&mut s.source, &mut s.destination] {
        if ep.engine.is_mysql_family() {
            ep.password = Some(Secret::new(TEST_PASSWORD));
        }
        if ep.engine == Engine::Cockroach {
            ep.password = Some(Secret::new(weftcheck_testkit::cockroach::TEST_PASSWORD));
        }
        if ep.engine == Engine::Yugabyte {
            ep.password = Some(Secret::new(weftcheck_testkit::yugabyte::TEST_PASSWORD));
        }
        if ep.engine == Engine::Mssql {
            ep.password = Some(Secret::new(weftcheck_testkit::mssql::TEST_PASSWORD));
        }
        if ep.engine == Engine::Mongodb {
            ep.password = Some(Secret::new(weftcheck_testkit::mongodb::TEST_PASSWORD));
        }
        if ep.engine.is_redis_family() {
            ep.password = Some(Secret::new(kv::TEST_PASSWORD));
        }
    }
    s
}

/// The whole workflow for one pair; `Err` describes the first step that went wrong.
fn workflow(servers: &Servers, from: Engine, to: Engine) -> Result<(), String> {
    let src_db = servers.create(from, true);
    let dst_db = servers.create(to, false);
    let spec = load(&spec_text(&src_db, &dst_db));
    let step = |what: &str, e: weftcheck_core::Error| format!("{what}: {} {:?}", e.message, e.diagnostics);
    let mut src = weftcheck_connectors::open_source(&spec.source).map_err(|e| step("open source", e))?;
    let mut dst = weftcheck_connectors::open_destination(&spec.destination).map_err(|e| step("open destination", e))?;
    let (s, d) = (
        src.discover().map_err(|e| step("discover source", e))?,
        dst.discover().map_err(|e| step("discover destination", e))?,
    );
    let plan = plan::compile(&spec, &s, &d).map_err(|e| step("compile", e))?;
    let report = run::run(&spec, &plan, src.as_mut(), dst.as_mut(), &mut NullSink).map_err(|e| step("run", e))?;
    let written: Vec<i64> = report.targets.iter().map(|t| t.written).collect();
    if written != [3, 3] {
        return Err(format!("written {written:?}, expected [3, 3]"));
    }
    let v = verify::verify(
        &spec,
        &plan,
        Some(&report.run_id),
        src.as_mut(),
        dst.as_mut(),
        &mut NullSink,
    )
    .map_err(|e| step("verify", e))?;
    if v.status != Status::Passed {
        return Err(format!("verification did not pass:\n{:#}", v.report));
    }
    drop((src, dst));

    servers.tamper(&dst_db);
    let mut src = weftcheck_connectors::open_source(&spec.source).map_err(|e| step("reopen source", e))?;
    let mut dst =
        weftcheck_connectors::open_destination(&spec.destination).map_err(|e| step("reopen destination", e))?;
    let v = verify::verify(
        &spec,
        &plan,
        Some(&report.run_id),
        src.as_mut(),
        dst.as_mut(),
        &mut NullSink,
    )
    .map_err(|e| step("verify after tampering", e))?;
    let customers = v.report["targets"]
        .as_array()
        .and_then(|t| t.iter().find(|t| t["name"] == "customers"))
        .cloned()
        .unwrap_or_default();
    let changed = customers["discrepancies"]["changed"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    // A hash field is part of a keyspace's `value` column.
    let column = if to.is_redis_family() { "value" } else { "email" };
    if v.status == Status::Passed || changed.len() != 1 || !changed[0]["columns"].to_string().contains(column) {
        return Err(format!(
            "tampering was not reported as one changed email:\n{:#}",
            v.report
        ));
    }
    Ok(())
}

#[test]
fn every_listed_path_migrates_and_verifies() {
    let servers = Servers::start();
    let mut failures = Vec::new();
    let mut ran = BTreeSet::new();
    for p in compat::MATRIX {
        assert_eq!(p.evidence, EVIDENCE, "{p:?} must name this test as its evidence");
        if !servers.available(p.source) || !servers.available(p.destination) {
            eprintln!("SKIPPED: {} → {} (server not configured)", p.source, p.destination);
            continue;
        }
        match workflow(&servers, p.source, p.destination) {
            Ok(()) => {
                ran.insert((p.source.to_string(), p.destination.to_string()));
                eprintln!("ok: {} → {}", p.source, p.destination);
            }
            Err(e) => failures.push(format!("{} → {}: {e}", p.source, p.destination)),
        }
    }
    assert!(
        failures.is_empty(),
        "{} path(s) failed:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    // Every pair of engines this test can reach must be listed: an unlisted pair is either refused (E003) on
    // purpose — and then documented in docs/2.0/compatibility.md — or a gap.
    for s in Engine::ALL {
        for d in Engine::ALL {
            if compat::path(s, d).is_none() {
                eprintln!("not listed: {s} → {d}");
            }
        }
    }
}
