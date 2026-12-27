//! The compatibility matrix: the source → destination paths Weftcheck accepts. A path is listed only when a
//! complete migrate-and-verify workflow for it — including verification catching a deliberate corruption — is
//! tested against real servers (docs/compatibility.md); two connectors existing is not enough. Spec loading refuses
//! any other pair (E003), saying why.

use crate::engines::Support;
use crate::model::Engine;

/// A supported path and the test that demonstrates it end to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Path {
    pub source: Engine,
    pub destination: Engine,
    /// `Supported` or `Limited`: nothing else is listed.
    pub status: Support,
    /// `crate::test_file::test_name` of the workflow test run against both real servers.
    pub evidence: &'static str,
    /// What the path does not preserve or check (`Limited` paths), in addition to each engine's own limitations.
    pub notes: &'static [&'static str],
}

const fn p(source: Engine, destination: Engine, evidence: &'static str) -> Path {
    Path {
        source,
        destination,
        status: Support::Supported,
        evidence,
        notes: &[],
    }
}

const fn limited(source: Engine, destination: Engine, notes: &'static [&'static str]) -> Path {
    Path {
        source,
        destination,
        status: Support::Limited,
        evidence: MATRIX_TEST,
        notes,
    }
}

/// Into MongoDB: what a relational row becomes (ADR-012).
const MONGO_IN: &[&str] = &[
    "the destination collection's validator declares the document shape (E121 otherwise)",
    "BSON dates keep milliseconds and there is no date or time type: write those as strings with text(), finer \
     timestamps are row errors",
    "foreign keys become ref() relationships, verified with $lookup",
];
/// Out of MongoDB: what a document becomes.
const MONGO_OUT: &[&str] = &[
    "only fields the validator types become columns; every other field is Json in `document`",
    "_id is the source key",
];
const MONGO_BOTH: &[&str] = &[
    "fields the validator types, and every other field through `document`, keep their BSON types",
    "the order of fields inside nested objects is not preserved",
];

/// Between Redis and Valkey (ADR-012): what a key keeps and what it does not.
const KEY_VALUE: &[&str] = &[
    "every key keeps its type, its value (binary-safe) and its absolute expiry time; persistent keys stay persistent",
    "no snapshot: keys changed, added or removed after the copy make verification not established",
    "stream consumer groups and pending entries are not copied",
];

/// Where the evidence for every path lives.
const MATRIX_TEST: &str = "weftcheck-connectors/tests/matrix.rs::every_listed_path_migrates_and_verifies";

use Engine::{Cockroach, Mariadb, Mongodb, Mssql, Mysql, Postgres, Redis, Sqlite, Tidb, Valkey, Yugabyte};

pub const MATRIX: &[Path] = &[
    p(Postgres, Postgres, MATRIX_TEST),
    p(Postgres, Mysql, MATRIX_TEST),
    p(Postgres, Mariadb, MATRIX_TEST),
    p(Postgres, Sqlite, MATRIX_TEST),
    p(Mysql, Postgres, MATRIX_TEST),
    p(Mysql, Mysql, MATRIX_TEST),
    p(Mysql, Mariadb, MATRIX_TEST),
    p(Mysql, Sqlite, MATRIX_TEST),
    p(Mariadb, Postgres, MATRIX_TEST),
    p(Mariadb, Mysql, MATRIX_TEST),
    p(Mariadb, Mariadb, MATRIX_TEST),
    p(Mariadb, Sqlite, MATRIX_TEST),
    p(Sqlite, Postgres, MATRIX_TEST),
    p(Sqlite, Mysql, MATRIX_TEST),
    p(Sqlite, Mariadb, MATRIX_TEST),
    p(Sqlite, Sqlite, MATRIX_TEST),
    p(Cockroach, Cockroach, MATRIX_TEST),
    p(Cockroach, Postgres, MATRIX_TEST),
    p(Cockroach, Mysql, MATRIX_TEST),
    p(Cockroach, Mariadb, MATRIX_TEST),
    p(Cockroach, Sqlite, MATRIX_TEST),
    p(Postgres, Cockroach, MATRIX_TEST),
    p(Mysql, Cockroach, MATRIX_TEST),
    p(Mariadb, Cockroach, MATRIX_TEST),
    p(Sqlite, Cockroach, MATRIX_TEST),
    p(Tidb, Tidb, MATRIX_TEST),
    p(Tidb, Postgres, MATRIX_TEST),
    p(Tidb, Mysql, MATRIX_TEST),
    p(Tidb, Mariadb, MATRIX_TEST),
    p(Tidb, Sqlite, MATRIX_TEST),
    p(Tidb, Cockroach, MATRIX_TEST),
    p(Postgres, Tidb, MATRIX_TEST),
    p(Mysql, Tidb, MATRIX_TEST),
    p(Mariadb, Tidb, MATRIX_TEST),
    p(Sqlite, Tidb, MATRIX_TEST),
    p(Cockroach, Tidb, MATRIX_TEST),
    p(Mssql, Mssql, MATRIX_TEST),
    p(Mssql, Postgres, MATRIX_TEST),
    p(Mssql, Mysql, MATRIX_TEST),
    p(Mssql, Mariadb, MATRIX_TEST),
    p(Mssql, Sqlite, MATRIX_TEST),
    p(Mssql, Cockroach, MATRIX_TEST),
    p(Mssql, Tidb, MATRIX_TEST),
    p(Postgres, Mssql, MATRIX_TEST),
    p(Mysql, Mssql, MATRIX_TEST),
    p(Mariadb, Mssql, MATRIX_TEST),
    p(Sqlite, Mssql, MATRIX_TEST),
    p(Cockroach, Mssql, MATRIX_TEST),
    p(Tidb, Mssql, MATRIX_TEST),
    p(Yugabyte, Yugabyte, MATRIX_TEST),
    p(Yugabyte, Postgres, MATRIX_TEST),
    p(Yugabyte, Mysql, MATRIX_TEST),
    p(Yugabyte, Mariadb, MATRIX_TEST),
    p(Yugabyte, Sqlite, MATRIX_TEST),
    p(Yugabyte, Cockroach, MATRIX_TEST),
    p(Yugabyte, Tidb, MATRIX_TEST),
    p(Yugabyte, Mssql, MATRIX_TEST),
    p(Postgres, Yugabyte, MATRIX_TEST),
    p(Mysql, Yugabyte, MATRIX_TEST),
    p(Mariadb, Yugabyte, MATRIX_TEST),
    p(Sqlite, Yugabyte, MATRIX_TEST),
    p(Cockroach, Yugabyte, MATRIX_TEST),
    p(Tidb, Yugabyte, MATRIX_TEST),
    p(Mssql, Yugabyte, MATRIX_TEST),
    limited(Mongodb, Mongodb, MONGO_BOTH),
    limited(Mongodb, Postgres, MONGO_OUT),
    limited(Mongodb, Mysql, MONGO_OUT),
    limited(Mongodb, Mariadb, MONGO_OUT),
    limited(Mongodb, Sqlite, MONGO_OUT),
    limited(Mongodb, Cockroach, MONGO_OUT),
    limited(Mongodb, Tidb, MONGO_OUT),
    limited(Mongodb, Mssql, MONGO_OUT),
    limited(Mongodb, Yugabyte, MONGO_OUT),
    limited(Postgres, Mongodb, MONGO_IN),
    limited(Mysql, Mongodb, MONGO_IN),
    limited(Mariadb, Mongodb, MONGO_IN),
    limited(Sqlite, Mongodb, MONGO_IN),
    limited(Cockroach, Mongodb, MONGO_IN),
    limited(Tidb, Mongodb, MONGO_IN),
    limited(Mssql, Mongodb, MONGO_IN),
    limited(Yugabyte, Mongodb, MONGO_IN),
    limited(Redis, Redis, KEY_VALUE),
    limited(Valkey, Valkey, KEY_VALUE),
    limited(Redis, Valkey, KEY_VALUE),
    limited(Valkey, Redis, KEY_VALUE),
];

/// Engines that can be read from, and written to, by some path.
pub fn sources() -> Vec<Engine> {
    Engine::ALL
        .into_iter()
        .filter(|e| MATRIX.iter().any(|p| p.source == *e))
        .collect()
}

pub fn destinations() -> Vec<Engine> {
    Engine::ALL
        .into_iter()
        .filter(|e| MATRIX.iter().any(|p| p.destination == *e))
        .collect()
}

pub fn path(source: Engine, destination: Engine) -> Option<&'static Path> {
    MATRIX
        .iter()
        .find(|p| p.source == source && p.destination == destination)
}

/// `Ok` for a listed path; otherwise why it is refused and what is possible instead.
pub fn check(source: Engine, destination: Engine) -> Result<(), String> {
    let names = |v: Vec<Engine>| v.iter().map(|e| e.to_string()).collect::<Vec<_>>().join(", ");
    if path(source, destination).is_some() {
        Ok(())
    } else if !sources().contains(&source) {
        Err(format!("{source} cannot be read from (sources: {})", names(sources())))
    } else if !destinations().contains(&destination) {
        Err(format!(
            "{destination} cannot be written to (destinations: {})",
            names(destinations())
        ))
    } else {
        let reach: Vec<Engine> = MATRIX
            .iter()
            .filter(|p| p.source == source)
            .map(|p| p.destination)
            .collect();
        Err(format!(
            "no tested workflow covers this pair; {source} migrates to: {}",
            names(reach)
        ))
    }
}

/// The `weftcheck.connectors/v1` document: implemented engines with their declared capabilities, the evaluated
/// candidates and the tested paths. `weftcheck connectors --json` and `GET /api/v1/connectors` both return it.
/// (Format v1 grew additively in 3.0: `engines`, `candidates`, and `status`/`notes` on paths.)
pub fn document() -> serde_json::Value {
    use crate::engines::{Addressing, CANDIDATES, Snapshot};
    use serde_json::json;
    let names = |v: Vec<Engine>| v.iter().map(|e| e.to_string()).collect::<Vec<_>>();
    let engines: Vec<_> = Engine::ALL
        .iter()
        .map(|e| {
            let d = e.descriptor();
            let c = d.capabilities;
            let addressing = match d.addressing {
                Addressing::Server {
                    schemes,
                    default_port,
                    schema_is_database,
                    default_schema,
                    ledger,
                } => json!({
                    "kind": "server",
                    "url": format!("{}user@host:{default_port}/database", schemes[0]),
                    "schemes": schemes,
                    "default_port": default_port,
                    "default_schema": if schema_is_database { "the URL's database" } else { default_schema },
                    "ledger": match ledger { crate::engines::Ledger::OwnSchema => "own_schema", crate::engines::Ledger::DestinationSchema => "destination_schema" },
                }),
                Addressing::File => json!({"kind": "file"}),
            };
            json!({
                "name": d.name,
                "display": d.display,
                "family": d.family.as_str(),
                "connector": d.connector,
                "connector_version": crate::VERSION,
                "tested_versions": d.tested_versions,
                "source": d.source.as_str(),
                "destination": d.destination.as_str(),
                "addressing": addressing,
                "auth": d.auth.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
                "capabilities": {
                    "catalog_discovery": c.catalog_discovery,
                    "foreign_keys": c.foreign_keys,
                    "transactional_batches": c.transactional_batches,
                    "snapshot": match c.snapshot { Snapshot::Consistent => "consistent".to_string(), Snapshot::Bounded(n) => format!("bounded: {n}"), Snapshot::None(n) => format!("none: {n}") },
                    "invariant_queries": c.invariant_queries,
                    "resume": c.resume,
                    "exclusive_lock": c.exclusive_lock,
                    "tls": c.tls,
                },
                "privileges": {"source": d.source_privileges, "destination": d.destination_privileges},
                "mapping": d.mapping,
                "limitations": d.limitations,
            })
        })
        .collect();
    let candidates: Vec<_> = CANDIDATES
        .iter()
        .map(|c| json!({"name": c.name, "display": c.display, "family": c.family.as_str(), "status": c.status.as_str(), "reason": c.reason}))
        .collect();
    let paths: Vec<_> = MATRIX
        .iter()
        .map(|p| {
            json!({
                "source": p.source.to_string(),
                "destination": p.destination.to_string(),
                "status": p.status.as_str(),
                "evidence": p.evidence,
                "notes": p.notes,
            })
        })
        .collect();
    json!({
        "format": "weftcheck.connectors/v1",
        "version": crate::VERSION,
        "sources": names(sources()),
        "destinations": names(destinations()),
        "engines": engines,
        "candidates": candidates,
        "paths": paths,
    })
}

/// The `weftcheck.advice/v1` document for one source → destination pair: whether the path is listed, why not, and
/// what a migration on it keeps, loses and needs. Everything comes from the matrix and the two descriptors, so the
/// CLI (`weftcheck connectors SOURCE DESTINATION --json`), the API and the dashboard's advisor cannot disagree.
pub fn advise(source: Engine, destination: Engine) -> serde_json::Value {
    use crate::engines::{Addressing, Ledger, Snapshot};
    use serde_json::json;
    let (s, d) = (source.descriptor(), destination.descriptor());
    let (sc, dc) = (s.capabilities, d.capabilities);
    // level: "kept" (guaranteed), "limited" (kept with a stated limit), "lost" (not available on this path).
    let g = |topic: &str, level: &str, text: String| json!({"topic": topic, "level": level, "text": text});
    let snapshot = |side: &str, e: &crate::engines::Descriptor| match e.capabilities.snapshot {
        Snapshot::Consistent => g(
            &format!("{side} snapshot"),
            "kept",
            format!("{} reads through one consistent, read-only snapshot", e.display),
        ),
        Snapshot::Bounded(n) => g(&format!("{side} snapshot"), "limited", format!("{}: {n}", e.display)),
        Snapshot::None(n) => g(&format!("{side} snapshot"), "lost", format!("{}: {n}", e.display)),
    };
    let mut guarantees = vec![
        if dc.transactional_batches {
            g(
                "Atomic batches",
                "kept",
                format!(
                    "each batch's rows and its ledger record commit together in {}",
                    d.display
                ),
            )
        } else {
            g(
                "Atomic batches",
                "limited",
                format!(
                    "{} has no transaction for a batch; see its limitations for what replaces it",
                    d.display
                ),
            )
        },
        if dc.resume {
            g(
                "Resume",
                "kept",
                "an interrupted run resumes after its last committed batch".into(),
            )
        } else {
            g(
                "Resume",
                "lost",
                format!("{} cannot resume an interrupted run", d.display),
            )
        },
        if dc.exclusive_lock {
            g(
                "One run at a time",
                "kept",
                "a second run against the destination is refused while one holds the lock".into(),
            )
        } else {
            g("One run at a time", "lost", format!("{} has no run lock", d.display))
        },
        snapshot("Source", s),
        snapshot("Destination", d),
        match (sc.foreign_keys, dc.foreign_keys) {
            (true, true) => g(
                "Relationships",
                "kept",
                "foreign keys between mapped tables are planned, and dangling references are counted".into(),
            ),
            (true, false) => g(
                "Relationships",
                "limited",
                format!(
                    "{} does not declare foreign keys: references carried with ref() are verified, not enforced",
                    d.display
                ),
            ),
            _ => g(
                "Relationships",
                "lost",
                format!("{} has no foreign keys to discover", s.display),
            ),
        },
        if sc.invariant_queries && dc.invariant_queries {
            g(
                "Invariants",
                "kept",
                "[[invariant]] queries can compare totals on both sides".into(),
            )
        } else {
            g(
                "Invariants",
                "lost",
                "[[invariant]] queries are refused on this path (E009)".into(),
            )
        },
        if sc.tls && dc.tls {
            g(
                "Encryption in transit",
                "kept",
                "TLS (disable, require, verify-full, ca_file) on both connections".into(),
            )
        } else {
            g(
                "Encryption in transit",
                "limited",
                "one side is a local file: only the other connection uses TLS".into(),
            )
        },
    ];
    let r = d.rules;
    guarantees.push(if r.binary_key_equality {
        g(
            "Distinct keys",
            "kept",
            format!(
                "{} compares keys byte for byte; a key mapping not provably one-to-one is warned (W103), and a second \
                 row with an existing key is refused, never overwritten",
                d.display
            ),
        )
    } else {
        g(
            "Distinct keys",
            "limited",
            format!(
                "{} compares text keys by collation (case, trailing spaces): distinct source keys can be one \
                 destination key. Text keys are warned (W103); the second row is refused, never overwritten, and the \
                 run stops at that batch",
                d.display
            ),
        )
    });
    let mut values = Vec::new();
    if r.uuid_as_bytes {
        values.push(format!(
            "{} has no UUID type: UUIDs are written as 16 bytes into a binary column",
            d.display
        ));
    }
    if r.text_refuses_nul {
        values.push(format!(
            "{} text cannot hold NUL characters: such values are row errors",
            d.display
        ));
    }
    if r.range.is_some() {
        values.push(format!(
            "{} checks each value against what the column can hold (ranges, encodings) before writing; a value it \
             would change is a row error, never altered",
            d.display
        ));
    }
    if !sc.catalog_discovery || !dc.catalog_discovery {
        values.push("the shape of a non-relational side is declared by its mapping, not read from a catalog".into());
    }
    values.push(
        "implicit conversions are only total, deterministic and lossless ones; anything else must be written in the \
         mapping (round(), to_utc(), text(), …), and the plan shows each one"
            .into(),
    );
    guarantees.push(g("Values", "kept", values.join("; ")));
    let addressing = |e: &crate::engines::Descriptor| match e.addressing {
        Addressing::Server {
            schemes,
            default_port,
            ledger,
            ..
        } => json!({
            "kind": "server",
            "url": format!("{}user@host:{default_port}/database", schemes[0]),
            "ledger": match ledger { Ledger::OwnSchema => "its own schema (ledger_schema, default weftcheck)", Ledger::DestinationSchema => "weftcheck_* tables or keys beside the data" },
        }),
        Addressing::File => json!({"kind": "file", "url": "path = \"file.db\""}),
    };
    let names = |v: Vec<Engine>| v.into_iter().map(|e| e.to_string()).collect::<Vec<_>>();
    let listed = path(source, destination);
    json!({
        "format": "weftcheck.advice/v1",
        "source": s.name,
        "destination": d.name,
        "status": listed.map(|p| p.status.as_str()).unwrap_or("refused"),
        "refusal": check(source, destination).err(),
        "evidence": listed.map(|p| p.evidence),
        "notes": listed.map(|p| p.notes).unwrap_or(&[]),
        "guarantees": guarantees,
        "configuration": {
            "source": {"addressing": addressing(s), "auth": s.auth.iter().map(|a| a.as_str()).collect::<Vec<_>>(), "privileges": s.source_privileges, "mapping": s.mapping},
            "destination": {"addressing": addressing(d), "auth": d.auth.iter().map(|a| a.as_str()).collect::<Vec<_>>(), "privileges": d.destination_privileges, "mapping": d.mapping},
        },
        "limitations": {"source": s.limitations, "destination": d.limitations},
        "alternatives": {
            "destinations_from_source": names(MATRIX.iter().filter(|p| p.source == source).map(|p| p.destination).collect()),
            "sources_to_destination": names(MATRIX.iter().filter(|p| p.destination == destination).map(|p| p.source).collect()),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advice_follows_the_matrix_and_the_descriptors() {
        for s in Engine::ALL {
            for d in Engine::ALL {
                let a = advise(s, d);
                match path(s, d) {
                    Some(p) => {
                        assert_eq!(a["status"], p.status.as_str());
                        assert!(a["refusal"].is_null());
                        assert_eq!(a["notes"].as_array().unwrap().len(), p.notes.len());
                    }
                    None => {
                        assert_eq!(a["status"], "refused");
                        assert_eq!(a["refusal"], check(s, d).unwrap_err());
                    }
                }
                let levels: Vec<&str> = a["guarantees"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|g| g["level"].as_str().unwrap())
                    .collect();
                assert!(
                    levels.iter().all(|l| ["kept", "limited", "lost"].contains(l)),
                    "{levels:?}"
                );
            }
        }
        // A key-value destination has no snapshot: the advice says so rather than promising one.
        let kv = advise(Engine::Redis, Engine::Valkey);
        let snap = kv["guarantees"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["topic"] == "Destination snapshot")
            .unwrap();
        assert_eq!(snap["level"], "lost");
        assert_eq!(kv["status"], "supported with limitations");
        // A refused pair says why and what is possible instead.
        let no = advise(Engine::Postgres, Engine::Redis);
        assert_eq!(no["status"], "refused");
        assert!(
            no["alternatives"]["destinations_from_source"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("mysql"))
        );
        assert_eq!(advise(Engine::Postgres, Engine::Mysql)["status"], "supported");
        // Collation-compared keys are a stated limit, from the descriptor (W103).
        let keys = |d: Engine| {
            advise(Engine::Postgres, d)["guarantees"]
                .as_array()
                .unwrap()
                .iter()
                .find(|g| g["topic"] == "Distinct keys")
                .unwrap()["level"]
                .clone()
        };
        assert_eq!(keys(Engine::Mysql), "limited");
        assert_eq!(keys(Engine::Sqlite), "kept");
    }

    /// docs/compatibility.md's table is a rendering of MATRIX: every engine as a row and a column, "—" exactly for
    /// unlisted pairs, "limited" exactly for Limited paths.
    #[test]
    fn the_documented_matrix_is_the_code() {
        let doc = include_str!("../../../docs/compatibility.md");
        let cells = |l: &str| -> Vec<String> {
            l.trim()
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim().trim_matches('*').to_string())
                .collect()
        };
        let by_display = |d: &str| {
            Engine::ALL
                .into_iter()
                .find(|e| e.descriptor().display.trim_start_matches("Microsoft ") == d)
                .unwrap_or_else(|| panic!("{d:?} is not an engine's display name"))
        };
        let mut lines = doc.lines().skip_while(|l| !l.starts_with("| from \\ to |"));
        let header: Vec<Engine> = cells(lines.next().expect("the matrix table"))[1..]
            .iter()
            .map(|d| by_display(d))
            .collect();
        assert_eq!(header, Engine::ALL, "columns: every engine, in Engine::ALL order");
        let mut rows = Vec::new();
        for l in lines.skip(1).take_while(|l| l.starts_with("| **")) {
            let c = cells(l);
            let from = by_display(&c[0]);
            rows.push(from);
            for (to, cell) in header.iter().zip(&c[1..]) {
                match path(from, *to) {
                    None => assert_eq!(cell, "—", "{from} → {to} is not listed"),
                    Some(p) => assert_eq!(
                        cell.starts_with("limited"),
                        p.status == Support::Limited,
                        "{from} → {to}: {cell:?} but {:?}",
                        p.status
                    ),
                }
            }
        }
        assert_eq!(rows, Engine::ALL, "rows: every engine, in Engine::ALL order");
    }

    /// docs/compatibility.md's "Not supported" table lists exactly the candidates, each under its status.
    #[test]
    fn the_documented_candidates_are_the_code() {
        let doc = include_str!("../../../docs/compatibility.md");
        let mut listed = 0;
        for l in doc
            .lines()
            .skip_while(|l| !l.starts_with("| Status | Engines |"))
            .skip(2)
        {
            let Some((status, engines)) = l.trim_matches('|').split_once('|') else {
                break;
            };
            for name in engines.split(", ") {
                let name = name.split(" (").next().unwrap().trim();
                let c = crate::engines::CANDIDATES
                    .iter()
                    .find(|c| c.display == name)
                    .unwrap_or_else(|| panic!("{name:?} is not a candidate"));
                assert!(
                    status.trim().eq_ignore_ascii_case(c.status.as_str()),
                    "{name}: {status} but {:?}",
                    c.status
                );
                listed += 1;
            }
        }
        assert_eq!(
            listed,
            crate::engines::CANDIDATES.len(),
            "every candidate is listed once"
        );
    }

    #[test]
    fn every_path_is_unique_and_names_its_evidence() {
        for (i, a) in MATRIX.iter().enumerate() {
            assert!(!a.evidence.is_empty());
            assert!(
                MATRIX[i + 1..]
                    .iter()
                    .all(|b| (b.source, b.destination) != (a.source, a.destination)),
                "{a:?} listed twice"
            );
        }
        assert!(check(Postgres, Postgres).is_ok());
        // A keyspace has no relational shape: those pairs are refused, naming what the source can reach.
        let e = check(Postgres, Redis).unwrap_err();
        assert!(e.contains("no tested workflow") && !e.contains("redis"), "{e}");
        let e = check(Redis, Postgres).unwrap_err();
        assert!(e.contains("redis, valkey") || e.contains("valkey, redis"), "{e}");
        for p in MATRIX {
            assert!(p.status.runnable(), "{p:?}: only tested statuses are listed");
            assert!(
                p.status == Support::Supported || !p.notes.is_empty(),
                "{p:?}: a limited path says why"
            );
            let (s, d) = (p.source.descriptor(), p.destination.descriptor());
            assert!(
                s.source.runnable() && d.destination.runnable(),
                "{p:?}: both roles must be available"
            );
            // A path cannot promise more than either engine's role.
            if s.source == Support::Limited || d.destination == Support::Limited {
                assert_eq!(p.status, Support::Limited, "{p:?}: an engine role is limited");
            }
        }
    }
}
