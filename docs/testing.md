# Testing

Tests are part of the implementation. A feature is done when its tests exist and pass.

Run everything: `WEFTCHECK_PG_BIN=<postgres bin> WEFTCHECK_REQUIRE_PG=1 cargo test --workspace --all-features`.
The benchmark is ignored by default; see [performance.md](performance.md).

## What exists

There are **no mocks or in-memory adapters**: every test of the executor, verifier and adapters runs against a real
PostgreSQL cluster or a real SQLite file. One test wrapper exists, `CrashBefore` in `e2e.rs`. It delegates to the real
destination and kills the real server before a chosen write.

| Layer | Where | Real or simulated |
|---|---|---|
| Unit: lexer, parser, checker, evaluator, canonical text and encoding, calendar, conversion rules, compiler, buckets | `weftcheck-core` unit tests | pure functions |
| Property | `expr::robustness` runs 3,000 grammar-generated expressions per run through parse, check and eval: no panic, and a non-nullable type never evaluates to NULL. Further properties: canonical encoding, calendar round trips | proptest |
| Mutation | expression parser (20,000 edits) and spec parser (5,000 character edits including multi-byte): no panic, every location inside the input | seeded, deterministic |
| PostgreSQL integration and end to end | `weftcheck-postgres/tests/e2e.rs`: copy and verify, defect classification, drift, server crash mid-run then resume, lock, changed spec refused with a diff, NULL paging, timestamp(p) rounding caught by verification | real PostgreSQL |
| TLS | `tests/tls.rs`: `disable`, `require`, `verify-full` with and without the CA, wrong host name | real PostgreSQL with a generated CA |
| SQLite | adapter unit tests; PG→SQLite through the CLI; non-STRICT refused | real SQLite (bundled) |
| CLI | `weftcheck-cli/tests/cli.rs`: every command, exit codes, JSON events and reports, spec errors with locations | real binary |
| Security | password via SCRAM on a SELECT-only role, absent from every output, report, ledger row and the server log; URL passwords refused unechoed; statement guard; row errors never carry values | real binary and PostgreSQL |
| **E1** fault corpus | `tests/faults.rs` | real PostgreSQL, faults injected with SQL |
| **E2** diagnostics corpus | `plan::tests::diagnostics_corpus_covers_every_code` | synthetic catalogs |
| **E3** crash injection | `cli.rs` `a_process_crash_at_every_failpoint_resumes_exactly` (process abort at `before_write_batch` and `after_write_batch`, feature `failpoints`); `e2e.rs` server kill mid-run | real binary, real PostgreSQL |
| **E4** two destinations, one mapping | `cli.rs`: the same `TARGETS` into PostgreSQL and into SQLite STRICT | real databases |
| Differential | `tests/differential.rs` | real PostgreSQL 18 |
| **E5** performance | `tests/bench.rs` (ignored; release mode) | real PostgreSQL |

## Evidence (2026-12-26, PostgreSQL 18.7, Windows 11)

- **E1:** 20 of 20 seeded faults detected, each with the expected evidence (missing, extra, duplicate, changed or
  dangling). The faults include:
  - a value swap that preserves counts and sums;
  - a trailing space;
  - an NFC→NFD change;
  - a 1 µs timestamp shift;
  - a one-part-in-10¹² float change;
  - a duplicate row (after dropping the primary key);
  - a key change.

  6 negative controls pass: baseline, no-op UPDATE, CLUSTER and VACUUM FULL, jsonb rebuilt with keys in another
  order, delete and re-insert, unrelated table.
- **E2:** every compiler code (E101–E119, W101, W102) is triggered by a realistic mistake and located inside its
  target. Completeness is checked against the compiler source.
- **E3:** a process abort at every failpoint, and a server crash mid-run, both resume to a verified destination with
  no duplicates or gaps.
- **E4:** one mapping, two destinations with different type systems, both verified.
- **E5:** at 1M rows, verification takes 0.69× the copy (bound: ≤ 2×). See [performance.md](performance.md).
- **Differential:** 4,000 seeded cases across 17 function families:
  - substr, replace, split_part and trim;
  - length, ASCII lower/upper;
  - round, trunc and abs;
  - numeric and checked-int arithmetic, including overflow;
  - numeric and text comparisons;
  - int() from text and from integral decimals;
  - epoch_ms, from_epoch_ms and date().

  0 mismatches against PostgreSQL. Errors must match errors; values must be canonically equal; text must match
  character for character; no decimal result differs in scale. A deliberately wrong oracle (ltrim for trim) is
  caught.

## Not covered

- **Intentional divergences** are excluded from the differential test:
  - `int()` of a non-integral decimal is an error in Weftcheck, while PostgreSQL rounds;
  - `int()` text with spaces or `_` is an error;
  - `lower`/`upper` beyond ASCII follow Unicode, not a collation;
  - `text()` of timestamps uses the ISO `T` form.
- The differential test does not generate NULL operands. Null propagation is covered by the property test.
- Crash injection is at named points, not at random instants.
- CI (`.github/workflows`) is configured but has not run on a hosted runner. Linux and macOS are untested.
- Only PostgreSQL 18.7 has been tested.

## PostgreSQL in tests

`weftcheck-testkit` runs `initdb` and `pg_ctl` from `WEFTCHECK_PG_BIN` (or `PATH`) on a free port, in a temporary
directory it removes afterwards. Without binaries, PostgreSQL tests print a loud skip notice. With
`WEFTCHECK_REQUIRE_PG=1` they fail instead, so a missing database never passes silently.

## Regression policy

Every defect found becomes a test that fails before the fix. Tests are never weakened to pass. A test that is wrong
is fixed, and the reason is recorded in the commit.

## Critical invariants

1. A completed run applied every batch exactly once (no duplicate, no gap) — E3.
2. Verification passes on a correct migration and fails, naming the key, on every seeded fault — E1.
3. The checker refuses every lossy implicit conversion and every unacknowledged relationship drop — E2.
4. Equal canonical values have equal encodings; different values have different encodings.
5. Weftcheck never issues a destructive statement and never writes to the source.
6. No secret appears in any output; no row value appears in reports or logs, except the keys and the stated
   exceptions in [security.md](security.md).
