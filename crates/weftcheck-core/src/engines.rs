//! Engine descriptors (ADR-011): what each connector declares about itself. The spec loader, the planner's value
//! rules, the compatibility matrix, the CLI, the API and the dashboard all read these; none of them assumes that
//! two engines can do the same things.
//!
//! An implemented engine is an `Engine` variant with a `Descriptor`. Every other engine that was evaluated is a
//! `Candidate`: data only, so that naming it is refused with the reason instead of "unknown engine".

use crate::model::{Bounded, CanonicalType, Column, Dec, Engine, Value, calendar};

/// The data model an engine stores natively. Anything other than `Relational` reaches the canonical (tabular)
/// model only through the explicit mapping its descriptor documents (ADR-012).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Relational,
    Document,
    KeyValue,
    WideColumn,
    Search,
    Analytics,
    Warehouse,
}

impl Family {
    pub fn as_str(self) -> &'static str {
        match self {
            Family::Relational => "relational",
            Family::Document => "document",
            Family::KeyValue => "key-value",
            Family::WideColumn => "wide-column",
            Family::Search => "search",
            Family::Analytics => "analytics",
            Family::Warehouse => "warehouse",
        }
    }
}

/// How far a role (source, destination) or a path is supported. Only `Supported` and `Limited` are backed by
/// automated tests against real servers; the other statuses describe candidates and are never runnable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Support {
    Supported,
    /// Supported and tested, with limitations the descriptor or the path lists.
    Limited,
    Planned,
    /// Evaluated: it could fit, but something named in its reason blocks it for now.
    Deferred,
    /// Not evaluated far enough to decide (usually: testing it needs an account or credentials).
    Research,
    Unsupported,
}

impl Support {
    pub fn as_str(self) -> &'static str {
        match self {
            Support::Supported => "supported",
            Support::Limited => "supported with limitations",
            Support::Planned => "planned",
            Support::Deferred => "evaluated, deferred",
            Support::Research => "needs research",
            Support::Unsupported => "unsupported",
        }
    }
    pub fn runnable(self) -> bool {
        matches!(self, Support::Supported | Support::Limited)
    }
}

/// How an endpoint is addressed in a spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Addressing {
    /// `url = "<scheme>user@host[:port]/database"`.
    Server {
        schemes: &'static [&'static str],
        default_port: u16,
        /// The URL's database is the default `schema` (MySQL: a schema is a database).
        schema_is_database: bool,
        /// The schema used when the spec names none (and the URL's database does not stand for it).
        default_schema: &'static str,
        /// Where the ledger lives (ADR-005).
        ledger: Ledger,
    },
    /// `path = "file"`.
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ledger {
    /// Its own schema, named by `ledger_schema` (default `weftcheck`).
    OwnSchema,
    /// Tables `weftcheck_*` in the destination schema; `ledger_schema` is refused.
    DestinationSchema,
}

/// How the snapshot that verification reads through behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snapshot {
    /// A repeatable-read, read-only snapshot: verification compares one consistent state.
    Consistent,
    /// Consistent for a bounded time only (the engine discards old versions); the note says how long.
    Bounded(&'static str),
    /// No snapshot: each read sees the data as it is then; the note says what verification can and cannot tell.
    None(&'static str),
}

/// What a connector can do. Every flag is backed by the connector's tests; the planner and the UI use them
/// instead of assuming an engine behaves like PostgreSQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Schemas are read from the catalog (`false`: the shape must be declared, see the descriptor's mapping).
    pub catalog_discovery: bool,
    /// Foreign keys are discovered, so relationships are planned and verified (dangling-reference counts).
    pub foreign_keys: bool,
    /// The rows, rejects and batch record of a batch commit in one transaction (ADR-005).
    pub transactional_batches: bool,
    /// Verification reads through a snapshot.
    pub snapshot: Snapshot,
    /// `[[invariant]]` SQL queries can run here.
    pub invariant_queries: bool,
    /// A run interrupted at any point resumes after its last committed batch.
    pub resume: bool,
    /// A second run against the same destination is refused while one holds the lock.
    pub exclusive_lock: bool,
    /// TLS with `disable | require | verify-full`, and `ca_file`.
    pub tls: bool,
}

/// A value rule the destination imposes beyond the column's canonical type (ranges, native encodings), checked
/// before writing: returns why the value cannot be stored, so it becomes a row error instead of a silent change.
pub type RangeCheck = fn(&Column, &Value) -> Option<&'static str>;

/// Destination value rules: what the planner's assignment and runtime checks must know about the engine.
#[derive(Debug, Clone, Copy)]
pub struct ValueRules {
    /// No native UUID type: a Uuid is written as 16 bytes into a binary column.
    pub uuid_as_bytes: bool,
    /// Text cannot contain NUL characters.
    pub text_refuses_nul: bool,
    /// Text and binary key columns compare byte for byte (with the default collation), so distinct values are
    /// distinct keys. False where collations may ignore case or trailing spaces, or `BINARY(n)` pads values: two
    /// distinct source keys can then be one destination key (see `plan::KeyMapping`).
    pub binary_key_equality: bool,
    pub range: Option<RangeCheck>,
}

/// An authentication method a connector implements and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    /// User name in the URL, password from `password_env` or the server's encrypted store.
    Password,
    /// A local file: the operating system's file permissions.
    FilePermissions,
}

impl Auth {
    pub fn as_str(self) -> &'static str {
        match self {
            Auth::Password => "password (password_env or the server's encrypted store)",
            Auth::FilePermissions => "file permissions",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Descriptor {
    pub engine: Engine,
    /// The spec's `engine = "…"` value.
    pub name: &'static str,
    pub display: &'static str,
    pub family: Family,
    /// The crate implementing it.
    pub connector: &'static str,
    /// Server versions the tests run against.
    pub tested_versions: &'static str,
    pub source: Support,
    pub destination: Support,
    pub addressing: Addressing,
    pub auth: &'static [Auth],
    pub capabilities: Capabilities,
    pub rules: ValueRules,
    /// Least privileges for each role (docs/connectors/<name>.md has the statements).
    pub source_privileges: &'static str,
    pub destination_privileges: &'static str,
    /// How the engine's data model maps to the canonical one, when it is not relational.
    pub mapping: Option<&'static str>,
    pub limitations: &'static [&'static str],
}

impl Engine {
    /// Every implemented engine, in the order the compatibility matrix lists them.
    pub const ALL: [Engine; 11] = [
        Engine::Postgres,
        Engine::Mysql,
        Engine::Mariadb,
        Engine::Sqlite,
        Engine::Cockroach,
        Engine::Yugabyte,
        Engine::Tidb,
        Engine::Mssql,
        Engine::Mongodb,
        Engine::Redis,
        Engine::Valkey,
    ];

    pub fn descriptor(self) -> &'static Descriptor {
        DESCRIPTORS
            .iter()
            .find(|d| d.engine == self)
            .expect("every engine has a descriptor")
    }

    pub fn from_name(name: &str) -> Option<Engine> {
        Engine::ALL.into_iter().find(|e| e.descriptor().name == name)
    }

    /// MySQL, MariaDB and TiDB share the protocol, SQL dialect and most type rules.
    pub fn is_mysql_family(self) -> bool {
        matches!(self, Engine::Mysql | Engine::Mariadb | Engine::Tidb)
    }

    /// Engines spoken to with the PostgreSQL protocol and catalog (one adapter crate).
    pub fn is_postgres_family(self) -> bool {
        matches!(self, Engine::Postgres | Engine::Cockroach | Engine::Yugabyte)
    }

    /// Redis and Valkey share the protocol, the data types and one adapter crate.
    pub fn is_redis_family(self) -> bool {
        matches!(self, Engine::Redis | Engine::Valkey)
    }
}

const SQL_SERVER_CAPS: Capabilities = Capabilities {
    catalog_discovery: true,
    foreign_keys: true,
    transactional_batches: true,
    snapshot: Snapshot::Consistent,
    invariant_queries: true,
    resume: true,
    exclusive_lock: true,
    tls: true,
};

pub static DESCRIPTORS: &[Descriptor] = &[
    Descriptor {
        engine: Engine::Postgres,
        name: "postgres",
        display: "PostgreSQL",
        family: Family::Relational,
        connector: "weftcheck-postgres",
        tested_versions: "18 (CI: the runner's PostgreSQL)",
        source: Support::Supported,
        destination: Support::Supported,
        addressing: Addressing::Server {
            schemes: &["postgres://", "postgresql://"],
            default_port: 5432,
            schema_is_database: false,
            default_schema: "public",
            ledger: Ledger::OwnSchema,
        },
        auth: &[Auth::Password],
        capabilities: SQL_SERVER_CAPS,
        rules: ValueRules {
            uuid_as_bytes: false,
            text_refuses_nul: true,
            binary_key_equality: true,
            range: Some(|c, v| pg_range(&c.ty, v)),
        },
        source_privileges: "CONNECT; USAGE on the schema; SELECT on the mapped tables",
        destination_privileges: "CONNECT; USAGE and INSERT on the mapped tables; CREATE on the database (once, for \
                                 the ledger schema) or a pre-created ledger schema with CREATE, INSERT and SELECT",
        mapping: None,
        limitations: &[
            "arrays, ranges, intervals, network, geometric and composite types are Opaque: usable only through text()",
        ],
    },
    Descriptor {
        engine: Engine::Mysql,
        name: "mysql",
        display: "MySQL",
        family: Family::Relational,
        connector: "weftcheck-mysql",
        tested_versions: "8.4",
        source: Support::Supported,
        destination: Support::Supported,
        addressing: Addressing::Server {
            schemes: &["mysql://"],
            default_port: 3306,
            schema_is_database: true,
            default_schema: "",
            ledger: Ledger::DestinationSchema,
        },
        auth: &[Auth::Password],
        capabilities: SQL_SERVER_CAPS,
        rules: ValueRules {
            uuid_as_bytes: true,
            text_refuses_nul: false,
            binary_key_equality: false,
            range: Some(|c, v| mysql_range(&c.ty, v)),
        },
        source_privileges: "SELECT on the mapped tables",
        destination_privileges: "SELECT, INSERT on the mapped tables; CREATE, INSERT, SELECT for the weftcheck_* \
                                 ledger tables",
        mapping: None,
        limitations: &[
            "InnoDB tables only (a non-transactional engine is refused)",
            "spatial and SET columns are Opaque",
        ],
    },
    Descriptor {
        engine: Engine::Mariadb,
        name: "mariadb",
        display: "MariaDB",
        family: Family::Relational,
        connector: "weftcheck-mysql",
        tested_versions: "11.8",
        source: Support::Supported,
        destination: Support::Supported,
        addressing: Addressing::Server {
            schemes: &["mariadb://", "mysql://"],
            default_port: 3306,
            schema_is_database: true,
            default_schema: "",
            ledger: Ledger::DestinationSchema,
        },
        auth: &[Auth::Password],
        capabilities: SQL_SERVER_CAPS,
        rules: ValueRules {
            uuid_as_bytes: true,
            text_refuses_nul: false,
            binary_key_equality: false,
            range: Some(|c, v| mysql_range(&c.ty, v)),
        },
        source_privileges: "SELECT on the mapped tables",
        destination_privileges: "SELECT, INSERT on the mapped tables; CREATE, INSERT, SELECT for the weftcheck_* \
                                 ledger tables",
        mapping: None,
        limitations: &["InnoDB tables only", "spatial and SET columns are Opaque"],
    },
    Descriptor {
        engine: Engine::Sqlite,
        name: "sqlite",
        display: "SQLite",
        family: Family::Relational,
        connector: "weftcheck-sqlite",
        tested_versions: "3 (bundled)",
        source: Support::Supported,
        destination: Support::Supported,
        addressing: Addressing::File,
        auth: &[Auth::FilePermissions],
        capabilities: Capabilities {
            tls: false,
            ..SQL_SERVER_CAPS
        },
        rules: ValueRules {
            uuid_as_bytes: true,
            text_refuses_nul: false,
            binary_key_equality: true,
            range: None,
        },
        source_privileges: "read access to the file",
        destination_privileges: "write access to the file and its directory (journal)",
        mapping: None,
        limitations: &[
            "destination tables must be STRICT (refused otherwise, E119): other tables convert values by affinity without an error",
        ],
    },
    Descriptor {
        engine: Engine::Cockroach,
        name: "cockroachdb",
        display: "CockroachDB",
        family: Family::Relational,
        connector: "weftcheck-postgres",
        tested_versions: "26.4",
        source: Support::Supported,
        destination: Support::Supported,
        addressing: Addressing::Server {
            schemes: &["postgresql://", "postgres://"],
            default_port: 26257,
            schema_is_database: false,
            default_schema: "public",
            ledger: Ledger::OwnSchema,
        },
        auth: &[Auth::Password],
        capabilities: Capabilities {
            snapshot: Snapshot::Bounded(
                "a serializable read-only transaction, valid while its versions are kept (gc.ttlseconds, 4 hours by \
                 default)",
            ),
            ..SQL_SERVER_CAPS
        },
        rules: ValueRules {
            uuid_as_bytes: false,
            text_refuses_nul: false,
            binary_key_equality: true,
            range: Some(|c, v| pg_range(&c.ty, v)),
        },
        source_privileges: "CONNECT on the database; USAGE on the schema; SELECT on the mapped tables",
        destination_privileges: "CONNECT; INSERT and SELECT on the mapped tables; CREATE on the database (once, for the \
                                 ledger schema) or a pre-created ledger schema with CREATE, INSERT and SELECT",
        mapping: None,
        limitations: &[
            "the run lock is a row lock held by an open transaction on a second connection, released when the process \
             ends (CockroachDB's advisory-lock functions do not lock)",
            "hidden columns (such as rowid) are not migrated: a table without a declared primary key needs source_key",
            "ARRAY, INTERVAL, INET, geospatial and other unmodelled types are Opaque: usable only through text()",
        ],
    },
    Descriptor {
        engine: Engine::Yugabyte,
        name: "yugabytedb",
        display: "YugabyteDB",
        family: Family::Relational,
        connector: "weftcheck-postgres",
        tested_versions: "2026.1 (CI: Linux container, one node, secure mode); 2025.1 or later required",
        source: Support::Supported,
        destination: Support::Supported,
        addressing: Addressing::Server {
            schemes: &["postgresql://", "postgres://"],
            default_port: 5433,
            schema_is_database: false,
            default_schema: "public",
            ledger: Ledger::OwnSchema,
        },
        auth: &[Auth::Password],
        capabilities: Capabilities {
            snapshot: Snapshot::Bounded(
                "a serializable, read-only, deferrable transaction, valid while the server keeps its history \
                 (timestamp_history_retention_interval_sec, 15 minutes by default)",
            ),
            ..SQL_SERVER_CAPS
        },
        rules: ValueRules {
            uuid_as_bytes: false,
            text_refuses_nul: true,
            binary_key_equality: true,
            range: Some(|c, v| pg_range(&c.ty, v)),
        },
        source_privileges: "CONNECT; USAGE on the schema; SELECT on the mapped tables",
        destination_privileges: "CONNECT; INSERT and SELECT on the mapped tables; CREATE on the database (once, for \
                                 the ledger schema) or a pre-created ledger schema with CREATE, INSERT and SELECT",
        mapping: None,
        limitations: &[
            "YSQL only (YCQL is a different data model)",
            "a source table needs a range-sharded primary key (PRIMARY KEY (id ASC)): reads by key range on a \
             hash-sharded key scan the whole table, so it is refused (E122)",
            "evidence is from one node: multi-node clusters (distributed transactions across nodes, clock skew) are \
             not tested",
            "the run lock is a session advisory lock: the server flag ysql_yb_enable_advisory_locks must be on (the default from 2025.1)",
            "arrays, ranges, intervals, network, geometric and composite types are Opaque: usable only through text()",
        ],
    },
    Descriptor {
        engine: Engine::Tidb,
        name: "tidb",
        display: "TiDB",
        family: Family::Relational,
        connector: "weftcheck-mysql",
        tested_versions: "8.5 (CI: Linux container)",
        source: Support::Supported,
        destination: Support::Supported,
        addressing: Addressing::Server {
            schemes: &["tidb://", "mysql://"],
            default_port: 4000,
            schema_is_database: true,
            default_schema: "",
            ledger: Ledger::DestinationSchema,
        },
        auth: &[Auth::Password],
        capabilities: Capabilities {
            snapshot: Snapshot::Bounded(
                "a snapshot transaction, valid while garbage collection waits for it (tidb_gc_max_wait_time, 24 hours \
                 by default)",
            ),
            ..SQL_SERVER_CAPS
        },
        rules: ValueRules {
            uuid_as_bytes: true,
            text_refuses_nul: false,
            binary_key_equality: false,
            range: Some(|c, v| mysql_range(&c.ty, v)),
        },
        source_privileges: "SELECT on the mapped tables (TiDB cannot mark a session read-only: grant nothing more)",
        destination_privileges: "SELECT, INSERT on the mapped tables; CREATE, INSERT, SELECT for the weftcheck_* \
                                 ledger tables",
        mapping: None,
        limitations: &[
            "the source session is not read-only at the server (TiDB rejects READ ONLY transactions): Weftcheck sends \
             it only SELECT statements, and the source user should hold only SELECT",
            "CHECK constraints are enforced only when tidb_enable_check_constraint is ON",
            "spatial and SET columns are Opaque",
        ],
    },
    Descriptor {
        engine: Engine::Mssql,
        name: "sqlserver",
        display: "Microsoft SQL Server",
        family: Family::Relational,
        connector: "weftcheck-mssql",
        tested_versions: "2022 (CI: Linux container)",
        source: Support::Supported,
        destination: Support::Supported,
        addressing: Addressing::Server {
            schemes: &["sqlserver://", "mssql://"],
            default_port: 1433,
            schema_is_database: false,
            default_schema: "dbo",
            ledger: Ledger::OwnSchema,
        },
        auth: &[Auth::Password],
        capabilities: Capabilities {
            snapshot: Snapshot::Bounded(
                "a SNAPSHOT-isolation transaction: the database needs ALLOW_SNAPSHOT_ISOLATION ON, and the snapshot \
                 lasts while tempdb keeps its row versions",
            ),
            ..SQL_SERVER_CAPS
        },
        rules: ValueRules {
            uuid_as_bytes: false,
            text_refuses_nul: false,
            binary_key_equality: false,
            range: Some(mssql_range),
        },
        source_privileges: "CONNECT; SELECT on the mapped tables (SQL Server cannot mark a session read-only: grant \
                            nothing more)",
        destination_privileges: "CONNECT; SELECT and INSERT on the mapped tables; CREATE SCHEMA and CREATE TABLE on \
                                 the database (once, for the ledger schema); ALTER on a table whose identity column is \
                                 assigned (SET IDENTITY_INSERT)",
        mapping: None,
        limitations: &[
            "verification needs ALLOW_SNAPSHOT_ISOLATION ON in both databases it reads",
            "datetime2(7), time(7) and datetimeoffset(7) values with sub-microsecond digits cannot be read: the run \
             stops with an error instead of rounding",
            "datetimeoffset is compared and written as a UTC instant: the original offset is not preserved",
            "datetime is read as SQL Server shows it (.000/.003/.007 ms) and only such values are written to it",
            "varchar and char with a non-UTF-8 collation accept only ASCII text (other characters would be replaced); \
             use nvarchar or a UTF-8 collation",
            "xml, sql_variant, geography, geometry, hierarchyid and rowversion are Opaque: usable only through text()",
        ],
    },
    Descriptor {
        engine: Engine::Mongodb,
        name: "mongodb",
        display: "MongoDB",
        family: Family::Document,
        connector: "weftcheck-mongodb",
        tested_versions: "8.0 (single-node replica set)",
        source: Support::Limited,
        destination: Support::Limited,
        addressing: Addressing::Server {
            schemes: &["mongodb://"],
            default_port: 27017,
            schema_is_database: true,
            default_schema: "",
            ledger: Ledger::DestinationSchema,
        },
        auth: &[Auth::Password],
        capabilities: Capabilities {
            foreign_keys: false,
            snapshot: Snapshot::Bounded(
                "a snapshot read session, consistent within the server's snapshot history window \
                 (minSnapshotHistoryWindowInSeconds, 300 s by default)",
            ),
            invariant_queries: false,
            ..SQL_SERVER_CAPS
        },
        rules: ValueRules {
            uuid_as_bytes: true,
            text_refuses_nul: false,
            binary_key_equality: true,
            range: Some(mongodb_range),
        },
        source_privileges: "the read role on the database (find and listCollections)",
        destination_privileges: "find and insert on the mapped collections; find, insert and createCollection on the \
                                 weftcheck_* ledger collections; update and remove on weftcheck_lock (a custom role: \
                                 docs/connectors/mongodb.md)",
        mapping: Some(
            "a database is a schema and a collection a table (ADR-012). Columns come from the collection's $jsonSchema \
             validator: _id is the key; each top-level property with one BSON type is a typed column; every other \
             field is carried in the Json column `document`. object and array fields are Json.",
        ),
        limitations: &[
            "a replica set or sharded cluster is required (transactions and snapshot reads): a standalone server is \
             refused",
            "destination collections must exist with a validator that declares _id, at validationLevel strict and \
             validationAction error (E121)",
            "sources are read in _id order: source_key must be _id",
            "BSON dates have millisecond precision, and there is no date-only or time type: write dates and times as \
             strings with text()",
            "the order of fields inside nested objects is not preserved (Weftcheck's JSON objects are unordered)",
            "validator rules other than bsonType, required, enum and maxLength are enforced by the server when a batch \
             commits: a violating row stops the run with nothing of its batch written",
            "foreign keys do not exist: relationships come from ref() and are verified with $lookup",
            "[[invariant]] queries cannot run on MongoDB (E009)",
            "mongodb+srv:// and URL options are not supported; the user authenticates against the URL's database",
        ],
    },
    key_value(
        Engine::Redis,
        "redis",
        "Redis",
        &["redis://"],
        "8.12 (Open Source, built from the release tarball, standalone)",
    ),
    key_value(
        Engine::Valkey,
        "valkey",
        "Valkey",
        &["valkey://", "redis://"],
        "9.2 (official Linux build, standalone)",
    ),
];

/// Redis and Valkey: one adapter (weftcheck-redis), the same mapping and limits; each server is identified on
/// connect and refused under the other engine's name.
const fn key_value(
    engine: Engine,
    name: &'static str,
    display: &'static str,
    schemes: &'static [&'static str],
    tested_versions: &'static str,
) -> Descriptor {
    Descriptor {
        engine,
        name,
        display,
        family: Family::KeyValue,
        connector: "weftcheck-redis",
        tested_versions,
        source: Support::Limited,
        destination: Support::Limited,
        addressing: Addressing::Server {
            schemes,
            default_port: 6379,
            schema_is_database: true,
            default_schema: "0",
            ledger: Ledger::DestinationSchema,
        },
        auth: &[Auth::Password],
        capabilities: Capabilities {
            catalog_discovery: false,
            foreign_keys: false,
            transactional_batches: true,
            snapshot: Snapshot::None(
                "keys are listed with SCAN when a run or a verification starts and each key is read once; a key \
                 changed, added or removed meanwhile is reported as source drift (not established), never hidden",
            ),
            invariant_queries: false,
            resume: true,
            exclusive_lock: true,
            tls: true,
        },
        rules: ValueRules {
            uuid_as_bytes: true,
            text_refuses_nul: false,
            binary_key_equality: true,
            range: Some(redis_range),
        },
        source_privileges: "an ACL user with +@read +info +select on the keyspaces' key patterns (~prefix*); \
                            docs/connectors/redis.md",
        destination_privileges: "an ACL user with +@read +info +select +eval and the write commands the batch script \
                                 runs, on the keyspaces' key patterns and ~weftcheck:*; docs/connectors/redis.md",
        mapping: Some(
            "a keyspace (a key prefix declared in the endpoint's `keyspaces`) is a table with the columns key (the \
             bytes after the prefix), type (string, hash, list, set, zset, stream), value (Json: the whole value, \
             binary-safe) and expires_at (the absolute expiry time, NULL for a persistent key). ADR-012.",
        ),
        limitations: &[
            "no snapshot: verification reports keys changed, added or removed after the copy as drift",
            "keys are listed and sorted in memory: at most 5,000,000 keys per keyspace",
            "a value of more than 100,000 elements, or a string of more than 64 MiB, stops the run",
            "stream consumer groups and their pending entries are not copied; entries, the last ID, the \
             entries-added count and the max deleted ID are",
            "hash fields with their own expiry times stop the run",
            "other types (modules, vector sets) stop the run",
            "standalone servers only: Redis Cluster and Sentinel are not supported",
            "paths only between Redis and Valkey: a keyspace has no relational shape",
            "[[invariant]] queries cannot run on Redis or Valkey (E009)",
        ],
    }
}

/// An evaluated engine that is not implemented (docs/3.0/ecosystem-research.md).
#[derive(Debug, Clone, Copy)]
pub struct Candidate {
    pub name: &'static str,
    pub display: &'static str,
    pub family: Family,
    /// `Planned`, `Deferred`, `Research` or `Unsupported`.
    pub status: Support,
    pub reason: &'static str,
}

const fn c(
    name: &'static str,
    display: &'static str,
    family: Family,
    status: Support,
    reason: &'static str,
) -> Candidate {
    Candidate {
        name,
        display,
        family,
        status,
        reason,
    }
}

use Family::*;
use Support::{Deferred, Planned, Research, Unsupported};

/// docs/3.0/ecosystem-research.md: the evidence and references behind each status and reason.
pub static CANDIDATES: &[Candidate] = &[
    // Relational and distributed SQL
    c(
        "aurora",
        "Amazon Aurora",
        Relational,
        Deferred,
        "wire-compatible with PostgreSQL and MySQL, but no test runs against Aurora itself (it needs an AWS account); \
         use engine postgres or mysql at your own risk until one does",
    ),
    c(
        "alloydb",
        "Google AlloyDB",
        Relational,
        Research,
        "wire-compatible with PostgreSQL; AlloyDB Omni could run in CI, but its licence is for evaluation and whether \
         it stands for the managed service is unverified",
    ),
    c(
        "oracle",
        "Oracle Database",
        Relational,
        Deferred,
        "meets the connector criteria, but every Rust driver needs Oracle's proprietary client library; waits for a \
         decision on that dependency",
    ),
    c(
        "db2",
        "IBM Db2",
        Relational,
        Unsupported,
        "no Rust driver (only IBM's proprietary CLI/ODBC library), and a consistent read needs locks that block writers",
    ),
    c(
        "firebird",
        "Firebird",
        Relational,
        Planned,
        "pure-Rust wire drivers and read-only snapshot transactions; next: a driver evaluation against Firebird 5",
    ),
    c(
        "h2",
        "H2",
        Relational,
        Unsupported,
        "Java only; its PostgreSQL protocol support is experimental by its own documentation",
    ),
    c(
        "hsqldb",
        "HSQLDB",
        Relational,
        Unsupported,
        "Java only, with no Rust client",
    ),
    c(
        "singlestore",
        "SingleStore",
        Relational,
        Deferred,
        "MySQL-compatible, but READ COMMITTED is its only isolation level: no consistent snapshot to read or verify",
    ),
    c(
        "vitess",
        "Vitess",
        Relational,
        Research,
        "MySQL-compatible through vtgate; cross-shard commits are atomic but not isolated, and a consistent snapshot \
         across shards is unverified",
    ),
    c(
        "planetscale",
        "PlanetScale",
        Relational,
        Research,
        "managed Vitess or PostgreSQL: follows the Vitess findings, and needs an account to test",
    ),
    // Document
    c(
        "couchbase",
        "Couchbase",
        Document,
        Deferred,
        "the official Rust SDK has no transactions: a batch and its ledger record cannot commit together",
    ),
    c(
        "ravendb",
        "RavenDB",
        Document,
        Unsupported,
        "only an unofficial alpha Rust client",
    ),
    c(
        "documentdb",
        "Amazon DocumentDB",
        Document,
        Research,
        "MongoDB-compatible, with transactions and snapshot reads, but testing it needs an AWS account",
    ),
    c(
        "cosmosdb",
        "Azure Cosmos DB",
        Document,
        Deferred,
        "a transactional batch stays within one partition and 100 operations, and there are no snapshot reads; needs \
         the idempotent-batch design of a future ADR",
    ),
    c(
        "firestore",
        "Google Firestore",
        Document,
        Research,
        "only a community Rust client, transaction write limits unverified, and testing needs a Google Cloud account",
    ),
    // Key-value and wide-column
    c(
        "aerospike",
        "Aerospike",
        KeyValue,
        Deferred,
        "multi-record transactions exist only in the paid Enterprise Edition (server 8 and later)",
    ),
    c(
        "dynamodb",
        "Amazon DynamoDB",
        KeyValue,
        Planned,
        "transactions of up to 100 items, an official SDK, and DynamoDB Local for CI; next: a mapping ADR and a \
         destination evaluation",
    ),
    c(
        "cassandra",
        "Apache Cassandra",
        WideColumn,
        Deferred,
        "a batch across partitions is atomic but not isolated, and there are no snapshot reads; needs the \
         idempotent-batch design of a future ADR",
    ),
    c(
        "scylladb",
        "ScyllaDB",
        WideColumn,
        Deferred,
        "as Cassandra: needs the idempotent-batch design of a future ADR",
    ),
    c(
        "hbase",
        "Apache HBase",
        WideColumn,
        Unsupported,
        "writes are atomic per row only, and there is no maintained Rust client",
    ),
    c(
        "bigtable",
        "Google Bigtable",
        WideColumn,
        Unsupported,
        "writes are atomic per row only; needs a Google Cloud account",
    ),
    // Search
    c(
        "elasticsearch",
        "Elasticsearch",
        Search,
        Deferred,
        "no transactions and near-real-time reads; needs the idempotent-batch design of a future ADR",
    ),
    c(
        "opensearch",
        "OpenSearch",
        Search,
        Deferred,
        "as Elasticsearch: needs the idempotent-batch design of a future ADR",
    ),
    // Analytical
    c(
        "clickhouse",
        "ClickHouse",
        Analytics,
        Deferred,
        "inserts are atomic per block only and its transactions are experimental; the first pilot for the \
         idempotent-batch ADR",
    ),
    c(
        "duckdb",
        "DuckDB",
        Analytics,
        Planned,
        "embedded, with snapshot isolation and an official driver, so testable locally like SQLite; next: an \
         evaluation test",
    ),
    c(
        "druid",
        "Apache Druid",
        Analytics,
        Unsupported,
        "ingestion is by batch tasks, not row writes a ledger can track",
    ),
    c(
        "snowflake",
        "Snowflake",
        Warehouse,
        Research,
        "needs a Snowflake account to test (no credentials are available), and the only Rust crate uses an \
         undocumented API",
    ),
    c(
        "bigquery",
        "Google BigQuery",
        Warehouse,
        Research,
        "meets the criteria on paper; needs a Google Cloud account to test, and no credentials are available",
    ),
    c(
        "redshift",
        "Amazon Redshift",
        Warehouse,
        Research,
        "not fully PostgreSQL-compatible; needs an AWS account to test, and no credentials are available",
    ),
    c(
        "databricks",
        "Databricks SQL",
        Warehouse,
        Research,
        "no official Rust driver, and needs a Databricks workspace to test; no credentials are available",
    ),
];

pub fn candidate(name: &str) -> Option<&'static Candidate> {
    CANDIDATES.iter().find(|c| c.name == name)
}

/// Why a spec's `engine` name cannot be used, with what to do instead.
pub fn refusal(name: &str) -> String {
    match candidate(name) {
        Some(c) => format!("{} is {}: {}", c.display, c.status.as_str(), c.reason),
        None => format!(
            "unknown engine {name:?}; available: {}",
            Engine::ALL
                .iter()
                .map(|e| e.descriptor().name)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// PostgreSQL's ranges: timestamps 4714-11-24 BC 00:00 to 294276-12-31 24:00 (exclusive), dates 4714-11-24 BC to
/// 5874897-12-31.
pub fn pg_range(ty: &CanonicalType, v: &Value) -> Option<&'static str> {
    match (ty, v) {
        (
            CanonicalType::Timestamp | CanonicalType::TimestampTz,
            Value::Timestamp(Bounded::Finite(us)) | Value::TimestampTz(Bounded::Finite(us)),
        ) => {
            let lo = calendar::compose(calendar::days_from_civil(-4713, 11, 24), 0);
            let hi = calendar::compose(calendar::days_from_civil(294277, 1, 1), 0);
            (*us < lo || *us >= hi).then_some("timestamp outside PostgreSQL's range")
        }
        (CanonicalType::Date, Value::Date(Bounded::Finite(d))) => {
            let (lo, hi) = (
                calendar::days_from_civil(-4713, 11, 24),
                calendar::days_from_civil(5874897, 12, 31),
            );
            (*d < lo || *d > hi).then_some("date outside PostgreSQL's range")
        }
        _ => None,
    }
}

/// SQL Server's ranges and the conversions it would otherwise make silently: replacing characters a non-UTF-8
/// varchar cannot hold, padding binary(n), rounding datetime to 1/300 s and smalldatetime to the minute.
pub fn mssql_range(c: &Column, v: &Value) -> Option<&'static str> {
    let day = |y, m, d| calendar::days_from_civil(y, m, d);
    let at = |y, m, d| calendar::compose(day(y, m, d), 0);
    let ty = c.native.split(['(', ' ']).next().unwrap_or("");
    // The declared length; None for (max) and unsized types.
    let n = c
        .native
        .split_once('(')
        .and_then(|(_, r)| r.split_once(')'))
        .and_then(|(n, _)| n.parse::<usize>().ok());
    match v {
        Value::Float(f) if !f.is_finite() => Some("SQL Server cannot store NaN or infinity"),
        Value::Decimal(Dec::NaN | Dec::Infinity | Dec::NegInfinity) => {
            Some("SQL Server cannot store a NaN or infinite decimal")
        }
        Value::Date(Bounded::Infinity | Bounded::NegInfinity)
        | Value::Timestamp(Bounded::Infinity | Bounded::NegInfinity)
        | Value::TimestampTz(Bounded::Infinity | Bounded::NegInfinity) => Some("SQL Server cannot store infinity"),
        Value::Date(Bounded::Finite(d)) if *d < day(1, 1, 1) || *d > day(9999, 12, 31) => {
            Some("date outside SQL Server's range 0001-01-01 to 9999-12-31")
        }
        Value::Timestamp(Bounded::Finite(us)) | Value::TimestampTz(Bounded::Finite(us)) => match ty {
            "datetime" if *us < at(1753, 1, 1) || *us >= at(10000, 1, 1) => {
                Some("timestamp outside datetime's range 1753-01-01 to 9999-12-31")
            }
            "datetime" if us.rem_euclid(1000) != 0 || ![0, 3, 7].contains(&(us.rem_euclid(10_000) / 1000)) => {
                Some("datetime stores 1/300 s: only millisecond endings .000, .003 and .007 are kept exactly")
            }
            "smalldatetime" if *us < at(1900, 1, 1) || *us >= at(2079, 6, 7) => {
                Some("timestamp outside smalldatetime's range 1900-01-01 to 2079-06-06")
            }
            "smalldatetime" if us.rem_euclid(60_000_000) != 0 => {
                Some("smalldatetime stores whole minutes: seconds would be rounded")
            }
            _ if *us < at(1, 1, 1) || *us >= at(10000, 1, 1) => {
                Some("timestamp outside SQL Server's range 0001-01-01 to 9999-12-31")
            }
            _ => None,
        },
        Value::Time(us) if *us >= 86_400_000_000 => Some("SQL Server's time cannot store 24:00:00"),
        Value::Text(s) => match ty {
            "nvarchar" | "nchar" => n
                .filter(|n| s.encode_utf16().count() > *n)
                .map(|_| "text longer than the column's length in UTF-16 code units"),
            "varchar" | "char" if c.native.to_ascii_uppercase().contains("UTF8") => n
                .filter(|n| s.len() > *n)
                .map(|_| "text longer than the column's length in bytes"),
            "varchar" | "char" if !s.is_ascii() => Some(
                "a varchar with a non-UTF-8 collation would replace non-ASCII characters: use nvarchar or a UTF-8 collation",
            ),
            _ => None,
        },
        Value::Bytes(b) => match ty {
            "binary" => n
                .filter(|n| b.len() != *n)
                .map(|_| "binary(n) would pad the value with zero bytes: its length must be exactly n"),
            "varbinary" => n.filter(|n| b.len() > *n).map(|_| "bytes longer than the column"),
            _ => None,
        },
        _ => None,
    }
}

/// What BSON cannot hold, by the column's BSON type (its `native`). JSON numbers must read back as the same number:
/// an integer fits 64 bits, any other number is a double that prints back the same (ADR-012). Extended JSON
/// wrappers (objects with `$` keys) are checked by the connector when it converts them.
/// Redis and Valkey: an expiry is a finite time after 1970 (PEXPIREAT takes milliseconds since the epoch). The value's
/// shape is checked against its type by the adapter, which sees both columns.
pub fn redis_range(c: &Column, v: &Value) -> Option<&'static str> {
    match (c.native.as_str(), v) {
        ("expires_at", Value::TimestampTz(Bounded::Finite(us))) if *us < 0 => {
            Some("Redis expiry times are after 1970-01-01")
        }
        ("expires_at", Value::TimestampTz(_)) if !matches!(v, Value::TimestampTz(Bounded::Finite(_))) => {
            Some("Redis expiry times are finite")
        }
        _ => None,
    }
}

pub fn mongodb_range(c: &Column, v: &Value) -> Option<&'static str> {
    match (c.native.as_str(), v) {
        ("objectId", Value::Text(s))
            if s.len() != 24 || !s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
        {
            Some("an ObjectId is 24 lowercase hexadecimal digits")
        }
        ("decimal", Value::Decimal(Dec::Finite(d))) => {
            let (digits, exp) = d.normalized().as_bigint_and_exponent();
            let len = digits.magnitude().to_string().len();
            // value = digits × 10^-exp; decimal128 holds 34 digits with exponents -6176 ..= 6111.
            (len > 34 || -exp < -6176 || -exp + (len as i64 - 1) > 6111 + 33)
                .then_some("decimal128 holds 34 significant digits within its exponent range: storing it would round")
        }
        (_, Value::TimestampTz(Bounded::Infinity | Bounded::NegInfinity)) => Some("BSON dates have no infinity"),
        ("object" | "document", Value::Json(j)) if is_ejson_scalar(j) => {
            Some("an Extended JSON scalar (such as {\"$numberLong\": …}) is not an object")
        }
        ("object", Value::Json(j)) if !j.is_object() => Some("the field's bsonType is object"),
        ("array", Value::Json(j)) if !j.is_array() => Some("the field's bsonType is array"),
        ("document", Value::Json(j)) if !j.as_object().is_some_and(|o| !o.is_empty()) => {
            Some("`document` holds a non-empty JSON object of the other fields (an empty one reads back as NULL)")
        }
        (_, Value::Json(j)) => json_numbers(j),
        _ => None,
    }
}

/// A one-key object naming an Extended JSON v2 type: a BSON scalar, not a document.
fn is_ejson_scalar(j: &serde_json::Value) -> bool {
    const KEYS: [&str; 16] = [
        "$numberInt",
        "$numberLong",
        "$numberDouble",
        "$numberDecimal",
        "$date",
        "$oid",
        "$binary",
        "$uuid",
        "$regularExpression",
        "$timestamp",
        "$minKey",
        "$maxKey",
        "$symbol",
        "$code",
        "$dbPointer",
        "$undefined",
    ];
    j.as_object()
        .is_some_and(|o| o.len() == 1 && o.keys().all(|k| KEYS.contains(&k.as_str())))
}

fn json_numbers(j: &serde_json::Value) -> Option<&'static str> {
    use std::str::FromStr;
    match j {
        serde_json::Value::Number(n) => {
            let s = n.to_string();
            let d = bigdecimal::BigDecimal::from_str(&s).ok()?;
            if d.is_integer() {
                i64::try_from(d.with_scale(0).into_bigint_and_exponent().0)
                    .err()
                    .map(|_| "a JSON integer beyond 64 bits has no BSON type: write it as {\"$numberDecimal\": \"…\"}")
            } else {
                let f = s.parse::<f64>().ok().filter(|f| f.is_finite());
                let same = f.and_then(|f| bigdecimal::BigDecimal::from_str(&f.to_string()).ok()) == Some(d);
                (!same).then_some("a JSON number a double cannot hold exactly: write it as {\"$numberDecimal\": \"…\"}")
            }
        }
        serde_json::Value::Array(a) => a.iter().find_map(json_numbers),
        // An Extended JSON wrapper: the connector converts and checks it.
        serde_json::Value::Object(o) if o.keys().any(|k| k.starts_with('$')) => None,
        serde_json::Value::Object(o) => o.values().find_map(json_numbers),
        _ => None,
    }
}

/// MySQL's and MariaDB's documented ranges (DATE, DATETIME, TIMESTAMP), and the values they cannot store at all.
/// TIMESTAMP is checked against the 2038 limit for both, though MariaDB 11.5+ goes further: one rule, the safe one.
pub fn mysql_range(ty: &CanonicalType, v: &Value) -> Option<&'static str> {
    let day = |y, m, d| calendar::days_from_civil(y, m, d);
    let at = |y, m, d, s: i128| calendar::compose(day(y, m, d), 0) + s * 1_000_000;
    match (ty, v) {
        (_, Value::Float(f)) if !f.is_finite() => Some("MySQL and MariaDB cannot store NaN or infinity"),
        (_, Value::Decimal(Dec::NaN | Dec::Infinity | Dec::NegInfinity)) => {
            Some("MySQL and MariaDB cannot store a NaN or infinite decimal")
        }
        (_, Value::Date(Bounded::Infinity | Bounded::NegInfinity))
        | (_, Value::Timestamp(Bounded::Infinity | Bounded::NegInfinity))
        | (_, Value::TimestampTz(Bounded::Infinity | Bounded::NegInfinity)) => {
            Some("MySQL and MariaDB cannot store infinity")
        }
        (CanonicalType::Date, Value::Date(Bounded::Finite(d))) if *d < day(1000, 1, 1) || *d > day(9999, 12, 31) => {
            Some("date outside DATE's range 1000-01-01 to 9999-12-31")
        }
        (CanonicalType::Timestamp, Value::Timestamp(Bounded::Finite(us)))
            if *us < at(1000, 1, 1, 0) || *us >= at(10000, 1, 1, 0) =>
        {
            Some("timestamp outside DATETIME's range 1000-01-01 to 9999-12-31")
        }
        (CanonicalType::TimestampTz, Value::TimestampTz(Bounded::Finite(us)))
            if *us < at(1970, 1, 1, 1) || *us >= at(2038, 1, 19, 3 * 3600 + 14 * 60 + 8) =>
        {
            Some("timestamp outside TIMESTAMP's range 1970-01-01 00:00:01 to 2038-01-19 03:14:07 UTC")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_server_refuses_what_it_would_silently_change() {
        let col = |native: &str| Column {
            name: "c".into(),
            ty: CanonicalType::text(),
            native: native.into(),
            nullable: true,
            default: None,
            identity: None,
            generated: false,
            sequence: None,
            unsigned: false,
            fraction_digits: None,
        };
        let text = |s: &str| Value::Text(s.into());
        let ts = |ms: i128| Value::Timestamp(Bounded::Finite(ms * 1000));
        // UTF-16 length: 🌍 is two code units.
        assert!(mssql_range(&col("nvarchar(3)"), &text("🌍🌍")).is_some());
        assert!(mssql_range(&col("nvarchar(4)"), &text("🌍🌍")).is_none());
        assert!(mssql_range(&col("nvarchar(max)"), &text(&"🌍".repeat(9999))).is_none());
        // Non-UTF-8 varchar: ASCII only; UTF-8 varchar: bytes.
        assert!(mssql_range(&col("varchar(10) COLLATE Latin1_General_CI_AS"), &text("é")).is_some());
        assert!(mssql_range(&col("varchar(10) COLLATE Latin1_General_CI_AS"), &text("plain")).is_none());
        assert!(mssql_range(&col("varchar(2) COLLATE Latin1_General_100_CI_AS_SC_UTF8"), &text("é")).is_none());
        assert!(mssql_range(&col("varchar(1) COLLATE Latin1_General_100_CI_AS_SC_UTF8"), &text("é")).is_some());
        // datetime ticks and range; smalldatetime minutes.
        assert!(mssql_range(&col("datetime"), &ts(3)).is_none());
        assert!(mssql_range(&col("datetime"), &ts(7)).is_none());
        assert!(mssql_range(&col("datetime"), &ts(1)).is_some());
        assert!(
            mssql_range(&col("datetime"), &ts(-10)).is_none(),
            "23:59:59.990 the day before is a tick"
        );
        assert!(mssql_range(&col("datetime"), &ts(-9)).is_some(), ".991 is not");
        assert!(mssql_range(&col("smalldatetime"), &ts(60_000)).is_none());
        assert!(mssql_range(&col("smalldatetime"), &ts(1_000)).is_some());
        // binary(n) pads; varbinary(n) does not.
        assert!(mssql_range(&col("binary(4)"), &Value::Bytes(vec![1, 2])).is_some());
        assert!(mssql_range(&col("varbinary(4)"), &Value::Bytes(vec![1, 2])).is_none());
        assert!(mssql_range(&col("float"), &Value::Float(f64::NAN)).is_some());
        assert!(mssql_range(&col("time(6)"), &Value::Time(86_400_000_000)).is_some());
    }

    #[test]
    fn mongodb_refuses_what_bson_would_change() {
        let col = |native: &str| Column {
            name: "c".into(),
            ty: CanonicalType::Opaque,
            native: native.into(),
            nullable: true,
            default: None,
            identity: None,
            generated: false,
            sequence: None,
            unsigned: false,
            fraction_digits: None,
        };
        let json = |s: &str| Value::Json(crate::model::value::parse_json(s).unwrap());
        let dec = |s: &str| Value::Decimal(Dec::Finite(s.parse().unwrap()));
        let bad = |n: &str, v: Value| mongodb_range(&col(n), &v).is_some();
        assert!(!bad("objectId", Value::Text("65a1b2c3d4e5f60718293a4b".into())));
        assert!(bad("objectId", Value::Text("65A1B2C3D4E5F60718293A4B".into())));
        assert!(bad("objectId", Value::Text("65a1".into())));
        assert!(!bad("decimal", dec("1234567890123456789012345678901234")));
        assert!(bad("decimal", dec("12345678901234567890123456789012345")));
        assert!(
            !bad("decimal", dec("1.500000000000000000000000000000000000000")),
            "trailing zeros are exact"
        );
        assert!(!bad("decimal", dec("1E-6176")));
        assert!(bad("decimal", dec("1E-6177")));
        assert!(bad("date", Value::TimestampTz(Bounded::Infinity)));
        assert!(bad("object", json("[1]")));
        assert!(bad("object", json(r#"{"$numberLong": "5"}"#)), "a long, not an object");
        assert!(bad("document", json(r#"{"$date": {"$numberLong": "0"}}"#)));
        assert!(!bad("array", json("[1]")));
        assert!(bad("document", json("{}")));
        assert!(bad("document", json("3")));
        assert!(!bad("document", json(r#"{"a": 1}"#)));
        // Numbers: 64-bit integers and doubles that print back the same.
        assert!(!bad(
            "object",
            json(r#"{"a": 9223372036854775807, "b": 0.1, "c": 2.0}"#)
        ));
        assert!(bad("object", json(r#"{"a": 9223372036854775808}"#)));
        assert!(bad("array", json("[0.10000000000000000555]")));
        assert!(!bad(
            "object",
            json(r#"{"a": {"$numberDecimal": "0.10000000000000000555"}}"#)
        ));
    }

    #[test]
    fn descriptors_are_complete_and_names_unique() {
        for e in Engine::ALL {
            let d = e.descriptor();
            assert_eq!(d.engine, e);
            assert_eq!(Engine::from_name(d.name), Some(e));
            assert_eq!(e.to_string(), d.name);
            assert!(!d.auth.is_empty() && !d.source_privileges.is_empty());
            assert!(
                d.family == Family::Relational || d.mapping.is_some(),
                "{} needs a mapping",
                d.name
            );
            assert!(
                candidate(d.name).is_none(),
                "{} is both implemented and a candidate",
                d.name
            );
        }
        for (i, c) in CANDIDATES.iter().enumerate() {
            assert!(!c.status.runnable(), "a candidate cannot be runnable: {}", c.name);
            assert!(CANDIDATES[i + 1..].iter().all(|o| o.name != c.name));
        }
    }

    #[test]
    fn refusals_say_why() {
        assert!(refusal("db2").contains("unsupported"));
        assert!(refusal("snowflake").contains("credentials"));
        assert!(refusal("nope").contains("available: postgres"));
    }
}
