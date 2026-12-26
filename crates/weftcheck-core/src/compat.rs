//! The compatibility matrix: the source → destination paths Weftcheck accepts. A path is listed only when a
//! complete migrate-and-verify workflow for it is tested against real servers (docs/2.0/compatibility.md);
//! two connectors existing is not enough. Spec loading refuses any other pair (E003).

use crate::model::Engine;

/// A supported path and the test that demonstrates it end to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Path {
    pub source: Engine,
    pub destination: Engine,
    /// `crate::test_file::test_name` of the workflow test run against both real servers.
    pub evidence: &'static str,
}

const fn p(source: Engine, destination: Engine, evidence: &'static str) -> Path {
    Path {
        source,
        destination,
        evidence,
    }
}

/// Where the evidence for every path lives.
const MATRIX_TEST: &str = "weftcheck-connectors/tests/matrix.rs::every_listed_path_migrates_and_verifies";

use Engine::{Mariadb, Mysql, Postgres, Sqlite};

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

/// `Ok` for a listed path; otherwise why it is refused.
pub fn check(source: Engine, destination: Engine) -> Result<(), &'static str> {
    if path(source, destination).is_some() {
        Ok(())
    } else if !sources().contains(&source) {
        Err("this engine is not supported as a source")
    } else if !destinations().contains(&destination) {
        Err("this engine is not supported as a destination")
    } else {
        Err("no tested workflow covers this pair")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
