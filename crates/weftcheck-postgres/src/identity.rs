//! Which server answered a PostgreSQL-protocol connection (docs/adr/015-postgresql-family-server-identity.md).
//!
//! The connector serves PostgreSQL, CockroachDB and YugabyteDB, and they differ in ways the connector relies on:
//! CockroachDB's advisory-lock functions succeed without locking and its catalog lists hidden columns; YugabyteDB
//! needs deferrable snapshots, a 2025.1 floor and range-sharded source keys. Every connection is
//! identified before it is used, and refused unless the server is the engine the spec names. Every later
//! `ep.engine` branch therefore describes the server, not only the configuration.
//!
//! The identity comes from three signals read in one query:
//! - `version()`: the product banner;
//! - `current_setting('crdb_version', true)`: set only by CockroachDB;
//! - built-in functions only some forks have: `yb_servers` (YugabyteDB), `aurora_version` (Aurora PostgreSQL).
//!
//! The PostgreSQL version number cannot tell them apart: CockroachDB 26.4 reports `server_version_num` 180000.
//! A server or proxy that deliberately imitates PostgreSQL in all three signals is not detected. TLS `verify-full`
//! authenticates the host, not the product.

use postgres::Client;
use weftcheck_core::model::Engine;
use weftcheck_core::{Error, Result};

const QUERY: &str = "SELECT version(), current_setting('crdb_version', true), \
     EXISTS (SELECT 1 FROM pg_catalog.pg_proc WHERE proname = 'yb_servers'), \
     EXISTS (SELECT 1 FROM pg_catalog.pg_proc WHERE proname = 'aurora_version')";

/// Products whose banner starts like PostgreSQL's but which are not PostgreSQL.
const FORKS: [(&str, &str); 6] = [
    ("Redshift", "Amazon Redshift"),
    ("Greenplum", "Greenplum"),
    ("Materialize", "Materialize"),
    ("RisingWave", "RisingWave"),
    ("QuestDB", "QuestDB"),
    ("CrateDB", "CrateDB"),
];

/// What the signals say the server is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Identity {
    /// An engine this connector serves, with its product version.
    Served(Engine, String),
    /// A PostgreSQL-compatible product the connector does not serve: its name and version, as far as known.
    Other(String),
    /// The signals contradict each other, or match no known banner.
    Ambiguous(String),
}

/// The server's signals, as read by `QUERY`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Signals {
    pub version: String,
    pub crdb_version: Option<String>,
    pub yb_functions: bool,
    pub aurora_functions: bool,
}

pub(crate) fn read(client: &mut Client) -> std::result::Result<Signals, postgres::Error> {
    let r = client.query_one(QUERY, &[])?;
    Ok(Signals {
        version: r.get(0),
        crdb_version: r.get::<_, Option<String>>(1).filter(|s| !s.is_empty()),
        yb_functions: r.get(2),
        aurora_functions: r.get(3),
    })
}

/// The first word after `prefix`, up to a space or a comma.
fn word_after<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(prefix)?;
    let end = rest.find([' ', ',']).unwrap_or(rest.len());
    Some(&rest[..end]).filter(|w| !w.is_empty())
}

fn is_version(v: &str) -> bool {
    !v.is_empty()
        && v.split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn identify(s: &Signals) -> Identity {
    let banner = s.version.trim();
    let crdb_banner = banner.starts_with("CockroachDB ");
    let yb_banner = banner.contains("-YB-");
    // Each product has two signals; one without the other is a contradiction, not a guess.
    if crdb_banner || s.crdb_version.is_some() {
        if !(crdb_banner && s.crdb_version.is_some()) {
            return Identity::Ambiguous(format!(
                "version() is {banner:?}, but the crdb_version setting is {}",
                if s.crdb_version.is_some() { "set" } else { "absent" }
            ));
        }
        // "CockroachDB CCL v26.4.3 (…)": the word starting with v.
        let v = banner
            .split_whitespace()
            .find_map(|w| w.strip_prefix('v').filter(|v| is_version(v)))
            .unwrap_or("?");
        return Identity::Served(Engine::Cockroach, v.to_string());
    }
    if yb_banner || s.yb_functions {
        if !(yb_banner && s.yb_functions) {
            return Identity::Ambiguous(format!(
                "version() is {banner:?}, but YugabyteDB's yb_servers() is {}",
                if s.yb_functions { "present" } else { "absent" }
            ));
        }
        // "PostgreSQL 15.12-YB-2026.1.3.3-b0 on …": the release after -YB-, without the build.
        let release = word_after(banner.split("-YB-").nth(1).unwrap_or(""), "")
            .map(|w| w.split('-').next().unwrap_or(w))
            .unwrap_or("?");
        return Identity::Served(Engine::Yugabyte, release.to_string());
    }
    if s.aurora_functions {
        return Identity::Other("Aurora PostgreSQL".into());
    }
    if let Some((_, name)) = FORKS.iter().find(|(marker, _)| banner.contains(marker)) {
        return Identity::Other((*name).to_string());
    }
    match word_after(banner, "PostgreSQL ") {
        Some(v) if is_version(v) => Identity::Served(Engine::Postgres, v.to_string()),
        _ => Identity::Ambiguous(format!("version() is {banner:?}, which is not a PostgreSQL banner")),
    }
}

/// YugabyteDB releases are numbered `<year>.<n>.…` from 2024.1; earlier ones are `2.x`. The floor is 2025.1
/// (ADR-013): advisory locks first exist there.
fn yb_supported(release: &str) -> bool {
    let mut parts = release.split('.').map(|p| p.parse::<u32>().ok());
    matches!((parts.next().flatten(), parts.next().flatten()), (Some(y), Some(n)) if (y, n) >= (2025, 1))
}

/// Refuses a server that is not the engine the spec names.
pub(crate) fn check(configured: Engine, id: &Identity, ctx: &str) -> Result<()> {
    let display = configured.descriptor().display;
    match id {
        Identity::Served(Engine::Yugabyte, v) if configured == Engine::Yugabyte && !yb_supported(v) => {
            Err(Error::precondition(format!(
                "{ctx}: YugabyteDB {v} is too old; Weftcheck needs 2025.1 or later"
            ))
            .with_hint("advisory locks, which the run lock uses, exist from YugabyteDB 2025.1"))
        }
        Identity::Served(e, _) if *e == configured => Ok(()),
        Identity::Served(e, v) => Err(Error::precondition(format!(
            "{ctx}: the server is {} {v}, but the spec says engine = \"{configured}\"",
            e.descriptor().display
        ))
        .with_hint(format!(
            "set engine = \"{e}\": {} and {} differ in locking and catalog rules",
            e.descriptor().display,
            display
        ))),
        Identity::Other(name) => Err(Error::precondition(format!(
            "{ctx}: the server is {name}, not {display}"
        ))
        .with_hint(format!(
            "Weftcheck does not support {name} through engine = \"{configured}\"; `weftcheck connectors` lists the supported engines and candidates"
        ))),
        Identity::Ambiguous(why) => Err(Error::precondition(format!(
            "{ctx}: cannot tell which database server this is ({why})"
        ))
        .with_hint(format!(
            "Weftcheck refuses a server it cannot identify as {display}: its locking and snapshot rules depend on the engine"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(version: &str, crdb: Option<&str>, yb: bool, aurora: bool) -> Signals {
        Signals {
            version: version.into(),
            crdb_version: crdb.map(String::from),
            yb_functions: yb,
            aurora_functions: aurora,
        }
    }

    const CRDB: &str = "CockroachDB CCL v26.4.3 (x86_64-w64-mingw32, built 2026/12/09 12:19:44, go1.26.11)";
    const YB: &str =
        "PostgreSQL 15.12-YB-2026.1.3.3-b0 on x86_64-pc-linux-gnu, compiled by clang version 17.0.6, 64-bit";

    #[test]
    fn real_banners_are_identified() {
        // Banners as the servers print them: PostgreSQL 18.7 (Windows, local), CockroachDB 26.4.3 (local),
        // YugabyteDB 2026.1.3.3 (CI, docs/3.0/yugabytedb-evaluation.md), PostgreSQL on Linux.
        assert_eq!(
            identify(&sig(
                "PostgreSQL 18.7 on x86_64-windows, compiled by msvc-19.51.36260, 64-bit",
                None,
                false,
                false
            )),
            Identity::Served(Engine::Postgres, "18.7".into())
        );
        assert_eq!(
            identify(&sig(
                "PostgreSQL 16.11 (Ubuntu 16.11-0ubuntu0.24.04.1) on x86_64-pc-linux-gnu, compiled by gcc",
                None,
                false,
                false
            )),
            Identity::Served(Engine::Postgres, "16.11".into())
        );
        assert_eq!(
            identify(&sig("PostgreSQL 17beta1 on x86_64", None, false, false)),
            Identity::Ambiguous(
                "version() is \"PostgreSQL 17beta1 on x86_64\", which is not a PostgreSQL banner".into()
            )
        );
        assert_eq!(
            identify(&sig(CRDB, Some(CRDB), false, false)),
            Identity::Served(Engine::Cockroach, "26.4.3".into())
        );
        assert_eq!(
            identify(&sig(YB, None, true, false)),
            Identity::Served(Engine::Yugabyte, "2026.1.3.3".into())
        );
    }

    #[test]
    fn forks_and_managed_variants_are_named() {
        assert_eq!(
            identify(&sig(
                "PostgreSQL 16.6 on aarch64-unknown-linux-gnu, compiled by gcc",
                None,
                false,
                true
            )),
            Identity::Other("Aurora PostgreSQL".into())
        );
        for (banner, name) in [
            (
                "PostgreSQL 8.0.2 on i686-pc-linux-gnu, compiled by GCC gcc (GCC) 3.4.2, Redshift 1.0.12103",
                "Amazon Redshift",
            ),
            (
                "PostgreSQL 12.12 (Greenplum Database 7.0.0 build commit:abc) on x86_64-pc-linux-gnu",
                "Greenplum",
            ),
            ("PostgreSQL 13.14.0-RisingWave-2.1.0 (abc)", "RisingWave"),
            (
                "PostgreSQL 12.3, compiled by Visual C++ build 1914, 64-bit, QuestDB",
                "QuestDB",
            ),
        ] {
            assert_eq!(
                identify(&sig(banner, None, false, false)),
                Identity::Other(name.into()),
                "{banner}"
            );
        }
    }

    #[test]
    fn contradicting_signals_are_ambiguous() {
        // A proxy that rewrites the banner but not the catalog, or the reverse.
        for s in [
            sig(
                "PostgreSQL 18.7 on x86_64-pc-linux-gnu",
                Some("CockroachDB CCL v26.4.3"),
                false,
                false,
            ),
            sig(CRDB, None, false, false),
            sig("PostgreSQL 15.12 on x86_64-pc-linux-gnu", None, true, false),
            sig(YB, None, false, false),
            sig("", None, false, false),
            sig("MySQL 8.4.13", None, false, false),
        ] {
            assert!(matches!(identify(&s), Identity::Ambiguous(_)), "{s:?}");
        }
    }

    #[test]
    fn the_configured_engine_must_be_the_server() {
        let pg = Identity::Served(Engine::Postgres, "18.7".into());
        let crdb = Identity::Served(Engine::Cockroach, "26.4.3".into());
        assert!(check(Engine::Postgres, &pg, "source x").is_ok());
        assert!(check(Engine::Cockroach, &crdb, "source x").is_ok());
        let e = check(Engine::Postgres, &crdb, "source x").unwrap_err();
        assert_eq!(
            e.message,
            "source x: the server is CockroachDB 26.4.3, but the spec says engine = \"postgres\""
        );
        assert!(e.hint.as_deref().unwrap().starts_with("set engine = \"cockroachdb\""));
        let e = check(Engine::Cockroach, &pg, "d").unwrap_err();
        assert!(e.message.contains("the server is PostgreSQL 18.7"), "{e}");
        let yb = |v: &str| Identity::Served(Engine::Yugabyte, v.into());
        let e = check(Engine::Postgres, &yb("2026.1.3.3"), "d").unwrap_err();
        assert_eq!(
            e.message,
            "d: the server is YugabyteDB 2026.1.3.3, but the spec says engine = \"postgres\""
        );
        assert!(e.hint.as_deref().unwrap().starts_with("set engine = \"yugabytedb\""));
        let e = check(Engine::Postgres, &Identity::Other("Aurora PostgreSQL".into()), "d").unwrap_err();
        assert_eq!(e.message, "d: the server is Aurora PostgreSQL, not PostgreSQL");
        // The 2025.1 floor: 2.x releases and 2024.x are refused, later ones accepted.
        for ok in ["2025.1.0.0", "2025.2.1.0", "2026.1.3.3"] {
            assert!(check(Engine::Yugabyte, &yb(ok), "d").is_ok(), "{ok}");
        }
        for old in ["2.20.8.0", "2024.2.3.0", "2024.1", "?"] {
            let e = check(Engine::Yugabyte, &yb(old), "d").unwrap_err();
            assert!(e.message.contains("is too old"), "{old}: {e}");
        }
        let e = check(Engine::Postgres, &Identity::Ambiguous("why".into()), "d").unwrap_err();
        assert!(
            e.message.contains("cannot tell which database server this is (why)"),
            "{e}"
        );
    }
}
