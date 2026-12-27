//! The connector registry (docs/2.0/connectors.md): the only place that maps an engine to its adapter. The CLI and
//! the server both open endpoints here, so every interface runs the same adapters against the same core.

use weftcheck_core::Result;
use weftcheck_core::adapter::{Destination, Source};
use weftcheck_core::model::{Dataset, Engine};
use weftcheck_core::spec::Endpoint;

pub type BoxSource = Box<dyn Source + Send>;
pub type BoxDestination = Box<dyn Destination + Send>;

pub fn open_source(ep: &Endpoint) -> Result<BoxSource> {
    Ok(match ep.engine {
        Engine::Postgres | Engine::Cockroach | Engine::Yugabyte => Box::new(weftcheck_postgres::PgSource::connect(ep)?),
        Engine::Mysql | Engine::Mariadb | Engine::Tidb => Box::new(weftcheck_mysql::MysqlSource::connect(ep)?),
        Engine::Sqlite => Box::new(weftcheck_sqlite::SqliteSource::open(ep)?),
        Engine::Mssql => Box::new(weftcheck_mssql::MssqlSource::connect(ep)?),
        Engine::Mongodb => Box::new(weftcheck_mongodb::MongoSource::connect(ep)?),
        Engine::Redis | Engine::Valkey => Box::new(weftcheck_redis::RedisSource::connect(ep)?),
    })
}

pub fn open_destination(ep: &Endpoint) -> Result<BoxDestination> {
    Ok(match ep.engine {
        Engine::Postgres | Engine::Cockroach | Engine::Yugabyte => {
            Box::new(weftcheck_postgres::PgDestination::connect(ep)?)
        }
        Engine::Mysql | Engine::Mariadb | Engine::Tidb => Box::new(weftcheck_mysql::MysqlDestination::connect(ep)?),
        Engine::Sqlite => Box::new(weftcheck_sqlite::SqliteDestination::open(ep)?),
        Engine::Mssql => Box::new(weftcheck_mssql::MssqlDestination::connect(ep)?),
        Engine::Mongodb => Box::new(weftcheck_mongodb::MongoDestination::connect(ep)?),
        Engine::Redis | Engine::Valkey => Box::new(weftcheck_redis::RedisDestination::connect(ep)?),
    })
}

/// Which side of a migration an endpoint is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Source,
    Destination,
}

/// Connects as `role` would (read-only for a source) and discovers the schema: a connection test that
/// exercises authentication, TLS and catalog privileges.
pub fn probe(ep: &Endpoint, role: Role) -> Result<Dataset> {
    match role {
        Role::Source => open_source(ep)?.discover(),
        Role::Destination => open_destination(ep)?.discover(),
    }
}
