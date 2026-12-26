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
/// automated tests against real servers; `Planned` and `Unsupported` are never runnable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Support {
    Supported,
    /// Supported and tested, with limitations the descriptor or the path lists.
    Limited,
    Planned,
    Unsupported,
}

impl Support {
    pub fn as_str(self) -> &'static str {
        match self {
            Support::Supported => "supported",
            Support::Limited => "supported with limitations",
            Support::Planned => "planned",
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
    pub const ALL: [Engine; 7] = [
        Engine::Postgres,
        Engine::Mysql,
        Engine::Mariadb,
        Engine::Sqlite,
        Engine::Cockroach,
        Engine::Tidb,
        Engine::Mssql,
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
        matches!(self, Engine::Postgres | Engine::Cockroach)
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
];

/// An evaluated engine that is not implemented (docs/3.0/database-research.md).
#[derive(Debug, Clone, Copy)]
pub struct Candidate {
    pub name: &'static str,
    pub display: &'static str,
    pub family: Family,
    /// `Planned` or `Unsupported`.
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
use Support::{Planned, Unsupported};

pub static CANDIDATES: &[Candidate] = &[
    c(
        "yugabytedb",
        "YugabyteDB",
        Relational,
        Planned,
        "connector in development for 3.0",
    ),
    c(
        "mongodb",
        "MongoDB",
        Document,
        Planned,
        "connector in development for 3.0",
    ),
    c("redis", "Redis", KeyValue, Planned, "connector in development for 3.0"),
    c(
        "valkey",
        "Valkey",
        KeyValue,
        Planned,
        "connector in development for 3.0",
    ),
    c(
        "aurora",
        "Amazon Aurora",
        Relational,
        Planned,
        "wire-compatible with PostgreSQL and MySQL, but no test runs against Aurora itself (it needs an AWS account); \
         use engine postgres or mysql at your own risk until one does",
    ),
    c(
        "oracle",
        "Oracle Database",
        Relational,
        Planned,
        "the only Rust driver needs Oracle Instant Client, a proprietary native library this project cannot ship",
    ),
    c(
        "db2",
        "IBM Db2",
        Relational,
        Unsupported,
        "no Rust driver: only IBM's proprietary CLI/ODBC library",
    ),
    c(
        "firebird",
        "Firebird",
        Relational,
        Planned,
        "a pure-Rust wire driver exists; not yet evaluated against the connector contract",
    ),
    c("couchbase", "Couchbase", Document, Unsupported, "no supported Rust SDK"),
    c("ravendb", "RavenDB", Document, Unsupported, "no Rust client"),
    c(
        "aerospike",
        "Aerospike",
        KeyValue,
        Planned,
        "no multi-record transactions before server 8; needs the idempotent-batch design of a future ADR",
    ),
    c(
        "cassandra",
        "Apache Cassandra",
        WideColumn,
        Planned,
        "no transaction spans a batch's rows and its ledger record; needs the idempotent-batch design of a future ADR",
    ),
    c(
        "scylladb",
        "ScyllaDB",
        WideColumn,
        Planned,
        "as Cassandra: needs the idempotent-batch design of a future ADR",
    ),
    c(
        "hbase",
        "HBase",
        WideColumn,
        Unsupported,
        "no Rust client; Thrift/REST gateways only",
    ),
    c(
        "elasticsearch",
        "Elasticsearch",
        Search,
        Planned,
        "no transactions and near-real-time reads; needs the idempotent-batch design of a future ADR",
    ),
    c(
        "opensearch",
        "OpenSearch",
        Search,
        Planned,
        "as Elasticsearch: needs the idempotent-batch design of a future ADR",
    ),
    c(
        "clickhouse",
        "ClickHouse",
        Analytics,
        Planned,
        "inserts are atomic per block but not across a batch and its ledger record; needs a future ADR",
    ),
    c(
        "druid",
        "Apache Druid",
        Analytics,
        Unsupported,
        "ingestion is by batch tasks, not row writes a ledger can track",
    ),
    c(
        "dynamodb",
        "Amazon DynamoDB",
        KeyValue,
        Planned,
        "transactions hold at most 100 items; testable with DynamoDB Local; not yet implemented",
    ),
    c(
        "bigtable",
        "Google Bigtable",
        WideColumn,
        Unsupported,
        "no transactions across rows; needs a Google Cloud account",
    ),
    c(
        "cosmosdb",
        "Azure Cosmos DB",
        Document,
        Planned,
        "needs an Azure account or the Linux emulator; not yet evaluated",
    ),
    c(
        "snowflake",
        "Snowflake",
        Warehouse,
        Planned,
        "needs a Snowflake account to test; no credentials are available",
    ),
    c(
        "bigquery",
        "Google BigQuery",
        Warehouse,
        Planned,
        "needs a Google Cloud account to test; no credentials are available",
    ),
    c(
        "redshift",
        "Amazon Redshift",
        Warehouse,
        Planned,
        "needs an AWS account to test; no credentials are available",
    ),
    c(
        "databricks",
        "Databricks SQL",
        Warehouse,
        Planned,
        "needs a Databricks workspace to test; no credentials are available",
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
