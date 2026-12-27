//! Server identity on the PostgreSQL connector (docs/adr/015-postgresql-family-server-identity.md), against real
//! servers: a connection is refused, with the engine to use, when the server is not the engine the spec names.
//! Each server is skipped (and reported) when it is not available, unless its WEFTCHECK_REQUIRE_* is set.
//! YugabyteDB is covered by crates/weftcheck-cli/tests/yugabyte.rs (Linux CI).

use weftcheck_core::Error;
use weftcheck_core::spec::{self, Endpoint, Secret};
use weftcheck_testkit::PgCluster;
use weftcheck_testkit::cockroach::{CrdbServer, TEST_PASSWORD};

fn endpoint(toml: &str, password: Option<&str>) -> Endpoint {
    let mut ep = spec::parse_endpoint(&format!("[endpoint]\n{toml}"), None).unwrap();
    ep.password = password.map(Secret::new);
    ep
}

fn refused(ep: &Endpoint) -> Vec<Error> {
    let mut errs = Vec::new();
    match weftcheck_connectors::open_source(ep) {
        Ok(_) => panic!("{} opened as a source", ep.describe()),
        Err(e) => errs.push(e),
    }
    match weftcheck_connectors::open_destination(ep) {
        Ok(_) => panic!("{} opened as a destination", ep.describe()),
        Err(e) => errs.push(e),
    }
    errs
}

#[test]
fn a_postgresql_server_is_not_cockroachdb() {
    let Some(pg) = PgCluster::start() else { return };
    let ep = endpoint(
        &format!("engine = \"cockroachdb\"\nurl = \"{}\"\n", pg.url("postgres")),
        None,
    );
    for e in refused(&ep) {
        assert!(e.message.contains("the server is PostgreSQL 1"), "{e}");
        assert!(e.message.contains("engine = \"cockroachdb\""), "{e}");
        assert_eq!(
            e.hint.as_deref().map(|h| h.starts_with("set engine = \"postgres\"")),
            Some(true),
            "{e}"
        );
    }
    // The engine it is: accepted.
    let ok = endpoint(
        &format!("engine = \"postgres\"\nurl = \"{}\"\n", pg.url("postgres")),
        None,
    );
    weftcheck_connectors::open_source(&ok).unwrap();
    weftcheck_connectors::open_destination(&ok).unwrap();
}

#[test]
fn a_cockroachdb_server_is_not_postgresql() {
    let Some(node) = CrdbServer::start() else { return };
    node.create_database("ident");
    let toml = |engine: &str| {
        format!(
            "engine = \"{engine}\"\nurl = \"{}\"\ntls = \"verify-full\"\nca_file = '{}'\n",
            node.url("ident"),
            node.ca_file().display()
        )
    };
    // Why it matters: CockroachDB's advisory-lock functions succeed without excluding anyone (destination.rs), so
    // the PostgreSQL run lock would let two processes write one destination at once.
    let ep = endpoint(&toml("postgres"), Some(TEST_PASSWORD));
    for e in refused(&ep) {
        assert!(e.message.contains("the server is CockroachDB 26."), "{e}");
        assert!(e.message.contains("engine = \"postgres\""), "{e}");
        assert_eq!(
            e.hint.as_deref().map(|h| h.starts_with("set engine = \"cockroachdb\"")),
            Some(true),
            "{e}"
        );
        assert!(!e.to_string().contains(TEST_PASSWORD), "{e}");
    }
    assert_eq!(
        node.scalar(
            "ident",
            "SELECT count(*) FROM information_schema.schemata WHERE schema_name = 'weftcheck'"
        ),
        "0",
        "a refused destination created nothing"
    );
    let ok = endpoint(&toml("cockroachdb"), Some(TEST_PASSWORD));
    weftcheck_connectors::open_source(&ok).unwrap();
    weftcheck_connectors::open_destination(&ok).unwrap();
}
