# Performance

Evidence E5 and the baseline future changes are measured against. Reproduce with:

```
WEFTCHECK_PG_BIN=<postgres bin> cargo test --release -p weftcheck-postgres --test bench -- --ignored --nocapture
```

(`WEFTCHECK_BENCH_ROWS` resizes the table; the default is 1,000,000.)

## Setup

`[FACT]` One machine: Intel Core i5-14400F, 16 GiB, Windows 11, PostgreSQL 18.7 on loopback with `fsync=off`
(the test cluster, `weftcheck-testkit`), Rust 1.99.1 release build. Client and server share the CPUs.

`[FACT]` Table `accounts`: bigint PK, text, nullable text, numeric(14,2), timestamptz, int, jsonb; 1,000,000 rows,
175 MiB on disk. The mapping applies `lower()` to one column and copies the rest. Default `batch_size` 5,000.

## Baseline (2026-12-26)

| Step | Time | Rows/s | Note |
|---|---|---|---|
| raw `COPY TO STDOUT` → `COPY FROM STDIN` | 4.85 s | 206k | floor: no parsing, transform or checks |
| source paging only | 4.25 s | 235k | the read side of a run |
| `weftcheck run` | 18.17 s | 55k | 3.7× the raw COPY |
| `weftcheck verify` | 12.60 s | 79k | **0.69× the run** |

`[FACT]` **E5 holds:** verification costs 0.69× the copy, against a bound of ≤ 2×. The ratio was between 0.65× and 0.87×
across five runs (two batch sizes, two write paths).

`[FACT]` Where a run's time goes, from separate timings of the same 1M rows:
- reading pages: ~4.2 s;
- source fingerprinting: ~1.6 s;
- the transform: ~1.5 s;
- encoding for the write: ~1.5 s;
- the server-side insert, which takes the rest.

`batch_size` 20,000 instead of 5,000 changed nothing (15.3 s vs 15.3 s with the COPY path below), so per-batch overhead
(transactions, ledger rows) is not significant.

## MySQL and MariaDB (2.0, 2026-12-26)

Reproduce with:

```
WEFTCHECK_MYSQL_BIN=<mysql bin> WEFTCHECK_MARIADB_BIN=<mariadb bin> WEFTCHECK_BENCH_ROWS=1000000 \
  cargo test --release -p weftcheck-mysql --test bench -- --ignored --nocapture
```

`[FACT]` Setup:
- the same machine as the PostgreSQL baseline;
- local MySQL 8.4.13 and MariaDB 11.8.10 test servers (`weftcheck-testkit`), on loopback with default durability;
- the same table shape: `BIGINT` PK, `VARCHAR`, nullable `VARCHAR`, `DECIMAL(14,2)`, `DATETIME(6)`, `INT`, `JSON`;
- 1,000,000 rows, `lower()` on one column, `batch_size` 5,000.

The floor here is the server copying the table to itself (`INSERT … SELECT`). That is not comparable to the
PostgreSQL floor, which pipes COPY data through the client.

| Engine | Server-side copy | `weftcheck run` | `weftcheck verify` | Verify ÷ run |
|---|---|---|---|---|
| MySQL 8.4 | 6.60 s | 13.62 s (73k rows/s) | 6.40 s (156k rows/s) | **0.47×** |
| MariaDB 11.8 | 2.56 s | 7.04 s (142k rows/s) | 6.04 s (166k rows/s) | **0.86×** |

`[FACT]` **E5 holds on both:** verification costs less than the ≤ 2× bound. A 200,000-row run gave the same ratios
(0.47× and 0.80×).

## Server and dashboard (2.0)

`[FACT]` A job in `weftcheck-server` calls the same `run::run` and `verify::verify` as the CLI, on a blocking
thread. A job's copy and verification therefore cost what the CLI's do. The server adds:
- one SQLite insert per engine event, a few per batch;
- the SSE stream, which reads new events once a second for each open job page.

No throughput claim is made for the HTTP API. Its state is one SQLite connection, and it is sized for one team's
dashboard (docs/limitations.md).

## Evaluated and not adopted

`[FACT]` **COPY FROM STDIN for batch writes** brought the run from 18.4 s to 15.3 s (−17%), with all tests passing.
**Not adopted:**
- PostgreSQL refuses COPY FROM on tables where row-level security applies to the user.
- COPY FROM does not invoke rules.

Supporting those destinations would need the `INSERT … SELECT FROM unnest` path kept as a second write path, and
the gain does not pay for two write paths and a wider statement guard.

## Known levers, not taken

`[INFERRED]` In order of expected gain:
1. **Overlap reading and writing.** Fetch page n+1 while page n is written. This is bounded by the slower side,
   so roughly −25%. It needs a second thread and a channel in the executor.
2. **A cheaper canonical encoding for decimals and JSON numbers** (`Value::encode` normalizes through
   `BigDecimal`). This could save most of the ~1.6 s of fingerprinting. It changes the encoding the verifier relies
   on, so it would need the fault corpus and the differential tests run again.

The MVP sets no throughput target beyond E5, so neither lever is needed now; both are recorded for EVOLUTION.
The run is about half the Phase 0 probe's ~113k rows/s. The probe used simpler types and did no transform,
fingerprint or ledger work.

`[FACT]` Limits of these numbers:
- one machine, `fsync=off`, and client and server on the same host;
- they are ratios and a regression baseline, not a capacity claim.
