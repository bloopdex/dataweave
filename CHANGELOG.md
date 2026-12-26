# Changelog

All notable changes are recorded here. Versions follow semantic versioning. The public surface:
- the CLI commands, options and exit codes;
- the spec format version;
- the ledger format version;
- the JSON formats (`weftcheck.plan/v1`, `weftcheck.verification/v1`, event lines).

## Unreleased (2.0.0)

### Added

- **MySQL 8.4 and MariaDB 11.8 connectors** (source and destination):
  - typed binary-protocol reads and writes;
  - strict `sql_mode` and UTC sessions;
  - in-schema ledger, named-lock exclusion;
  - TLS without plaintext fallback;
  - redaction of row values from server messages.
- **SQLite as a source**, read-only, with strict storage-class decoding.
- **Compatibility matrix**: 16 source → destination paths, each tested end to end against real servers
  (`weftcheck connectors`, docs/compatibility.md). Untested pairs are refused (E003).
- **Canonical model**:
  - `Int8` and `Int24`;
  - unsigned integers;
  - fractional-second precision (`timestamp(p)`, `DATETIME(fsp)`): a value that would round is a row error.
- **Diagnostics:** E120 (non-InnoDB destination table); E012 now covers `ledger_schema` on MySQL and MariaDB.
- **`weftcheck-connectors` registry**, shared by every interface.

### Changed

- E003 now means "pair not in the compatibility matrix" (it was "source is not PostgreSQL").
- PostgreSQL `timestamp(p)`/`time(p)` with p < 6: a value with more fractional digits is now a row error. It used
  to be written, rounded by PostgreSQL, and reported by verification.

### Fixed

- The TLS test failed on Linux: PostgreSQL ignores a server key readable by others.

## 1.0.0 — 2026-12-26

First release.

- **Specification:** TOML format version 1, and a total, typed expression language with 33 functions. The checker
  reports every type, nullability, key, coverage and relationship problem at once, with its location and a hint.
  Codes are listed in docs/diagnostics.md.
- **Conversions:** implicit only when total, deterministic and lossless. Values that can fail (lengths, widths,
  scales, enum labels, ranges) are checked before writing and become row errors. They are never truncated or
  rounded.
- **Run:**
  - keyset-paged batches, each committed with its ledger record in one transaction;
  - resume after any interruption, refused if the spec (with the changed lines shown) or the referenced schema
    changed;
  - one run at a time (advisory lock or file lock);
  - transient errors retried;
  - `on_row_error = fail | reject` with a limit, rejects recorded by key and reason.
- **Verify:**
  - keyed multiset hashing in 4,096 buckets per target over consistent snapshots;
  - drill-down classifies missing, extra, duplicate and changed rows, by key and column;
  - source drift is detected against copy-time fingerprints;
  - relationship integrity is checked with destination queries;
  - declared aggregate invariants are compared;
  - results are recorded in the ledger.
- **Engines:** PostgreSQL source; PostgreSQL and SQLite (STRICT) destinations. TLS `disable`, `require` and
  `verify-full` (system roots plus optional `ca_file`) via rustls.
- **CLI:** `check`, `plan`, `discover`, `run`, `verify`, `history`, `abandon`; human or JSON events; exit codes
  0/1/2/3.
- **Safety:**
  - no DDL except the ledger;
  - a statement guard on every destination statement;
  - read-only source sessions;
  - passwords only from environment variables, refused in URLs, and absent from every output (tested with real
    SCRAM authentication).
- **Evidence:**
  - fault corpus 20/20 detected with 0 false alarms;
  - every diagnostic code covered;
  - crash and resume at every failpoint;
  - one mapping into two destinations;
  - verification at 0.69× the copy time at 1M rows;
  - 4,000 differential cases against PostgreSQL with 0 mismatches.

Known limitations: docs/limitations.md.
