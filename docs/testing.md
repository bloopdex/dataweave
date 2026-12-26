# Testing strategy

Tests are part of the implementation. A feature is done when its tests exist and pass.

## Layers

| Layer | Scope | Real or simulated |
|---|---|---|
| Unit (`weftcheck-core`) | lexer, parser, checker rules, evaluator functions, canonical text/encoding, calendar math, decimal rules, bucket aggregation, drill-down classification, plan ordering | pure functions |
| Executor/verifier logic | resume, rejects, drift, ledger interpretation | an **in-memory adapter** (a test double, labelled as such) |
| PostgreSQL integration | discovery, paging, text round trips of every type, batch + ledger atomicity, read-only enforcement, statement guard, advisory lock | **real PostgreSQL** clusters started by `weftcheck-testkit` |
| SQLite integration | STRICT discovery, storage classes, ledger, file lock | real SQLite (bundled) |
| End-to-end CLI | `check`, `plan`, `run`, `verify`, `history`, `abandon` on real databases, exit codes, report formats | real binaries and databases |
| Fault corpus (E1) | one fixture per fault class: dropped, extra, duplicated, altered row; rounding; truncation; time-zone shift; broken relationship; key collision; source drift — verification must detect and locate each; fault-free migrations must pass | real PostgreSQL, faults injected with SQL after the run |
| Checker corpus (E2) | specs with expected diagnostics (lossy conversion, NOT NULL, dropped relationship, uncovered column, cycle) | catalogs from real databases and synthetic catalogs |
| Crash injection (E3) | process killed at named failpoints (before write, after write before commit, after commit) and at random times; resumed runs must verify with no duplicates or gaps | real binary, real PostgreSQL; failpoints compiled only with the `failpoints` feature |
| Differential | every expression function and every canonical text form compared with PostgreSQL's own result on generated inputs | real PostgreSQL |
| Property | canonical encoding (equal values ⇔ equal encodings), calendar round trips, decimal text round trips, multiset hash order-independence, parser never panics | proptest |
| Fuzz-style | spec parser and expression parser on mutated inputs: no panic, bounded time | seeded mutation harness in the test suite |
| Security | no password in any output (sentinel), no row value in logs/reports without `--show-values` (sentinel), refused password URLs, statement guard | real binaries |
| Performance | named benchmarks (Phase 8) | real PostgreSQL |

## PostgreSQL in tests

`weftcheck-testkit` runs `initdb` and `pg_ctl` from `WEFTCHECK_PG_BIN` (or `PATH`) into a temporary directory on a free port
and removes it afterwards. When no PostgreSQL binaries are found, PostgreSQL tests print a loud skip notice — unless
`WEFTCHECK_REQUIRE_PG=1`, in which case they fail. CI sets it, so a missing database can never pass silently.

## Regression policy

Every defect found becomes a test that fails before the fix. Tests are never weakened to pass; a test that is wrong is fixed
with the reason recorded in the commit.

## Critical invariants

1. A completed run applied every batch exactly once (no duplicate, no gap) — E3.
2. Verification passes on a correct migration and fails, naming the key, on every seeded fault — E1.
3. The checker refuses every lossy implicit conversion and every unacknowledged relationship drop — E2.
4. Equal canonical values have equal encodings; different values have different encodings.
5. Weftcheck never issues a destructive statement and never writes to the source.
6. No secret and, by default, no row value appears in any output.
