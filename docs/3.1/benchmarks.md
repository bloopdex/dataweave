# Benchmarks: PostgreSQL and YugabyteDB (3.1)

What these numbers are: wall-clock times of the release `weftcheck` binary on one CI virtual machine, three repeats per
case. They compare cases with each other on that machine; they are not a capacity claim for any deployment.
Engine-wide figures for 1.0 and 2.0 are in [performance.md](../performance.md).

## How to reproduce

```sh
ci/bench/postgres-family.sh 200000 3   # ROWS REPEATS; Linux, Docker, cargo, a PostgreSQL service
```

It sets the PostgreSQL service's `postgres` password to a public value, so it refuses to run unless `CI=true` or
`WEFTCHECK_BENCH_THROWAWAY_HOST=1`.

The script builds `weftcheck` in release mode, starts a secure one-node YugabyteDB in Docker, uses the machine's
PostgreSQL service, creates the data in the database (not through Weftcheck), and times `weftcheck run --no-verify`
and then `weftcheck verify` for each case into a fresh destination database. Recorded here: lab run 52032121047.

## Setup

| | |
|---|---|
| Machine | GitHub `ubuntu-24.04` runner: 4 vCPUs (Intel Xeon 6973P-C), 15 GiB, Linux 7.0 (Azure) |
| PostgreSQL | 16.16 (the runner's package), default configuration, TCP on 127.0.0.1, no TLS |
| YugabyteDB | 2026.1.3.3 (`yugabytedb/yugabyte:2026.1.3.3-b3` pinned by digest), one node, `yugabyted start --secure`, host network, TLS `verify-full` |
| Client | `weftcheck` 3.0.0 + this branch, release build, on the same machine as both servers |
| Data | one table, 200,000 rows: `id bigint` key, `varchar(64)`, `numeric(12,2)`, `timestamptz`, `jsonb` (about 120 bytes per row) |
| Run | `batch_size = 1000`, every column mapped as is |

## Copy and verification

Median of 3 (the three values in brackets), seconds, including process start, connection, discovery and ledger
creation.

| Source → destination | Copy | Verify | Copy rows/s |
|---|---|---|---|
| PostgreSQL → PostgreSQL | 1.51 (1.49, 1.51, 1.56) | 0.91 (0.91, 0.91, 1.21) | 132,000 |
| PostgreSQL → YugabyteDB, hash key | 4.85 (4.82, 4.85, 5.20) | 1.77 (1.69, 1.77, 1.77) | 41,000 |
| PostgreSQL → YugabyteDB, range key | 4.55 (4.43, 4.55, 4.70) | 1.68 (1.65, 1.68, 1.95) | 44,000 |
| YugabyteDB (range) → PostgreSQL | 1.82 (1.82, 1.82, 1.89) | 1.82 (1.73, 1.82, 1.99) | 110,000 |
| YugabyteDB (range) → YugabyteDB, hash key | 5.50 (5.17, 5.50, 5.54) | 2.70 (2.55, 2.70, 2.71) | 36,000 |
| YugabyteDB (range) → YugabyteDB, range key | 4.94 (4.92, 4.94, 5.49) | 2.65 (2.49, 2.65, 2.89) | 40,000 |

What the numbers show, on this machine:
- Writing is the cost of a YugabyteDB destination: copies into YugabyteDB take about three times as long as into
  PostgreSQL. Reading from YugabyteDB costs about 20% more than from PostgreSQL (1.82 s against 1.51 s).
- A hash-sharded destination costs about 7% more to copy into (4.85 s against 4.55 s) and verifies in about the same
  time: the one sort per verification is small at this size.
- Verification includes the 0.5 s deferrable-snapshot wait on each YugabyteDB side (docs/3.1/yugabytedb.md).

## Hash-sharded sources: why E122 refuses them

Not a copy: E122 refuses a hash-sharded source before anything runs. This measures what the copy would do, page by
page, on the same server (same run, 200,000 rows): 20 consecutive pages of `SELECT id FROM t WHERE id > $k ORDER BY id
LIMIT 1000`.

| Key | 20 pages | One page at k = 100,000 (EXPLAIN ANALYZE) |
|---|---|---|
| range (`PRIMARY KEY (id ASC)`) | 81 ms | Index Scan, 1,000 rows, 1.8 ms |
| hash (`PRIMARY KEY (id)`) | 1,831 ms | Seq Scan of 100,000 rows and a top-N sort, 110 ms |

A hash page reads every row above the key, so the 200 pages of a full copy would read about 20 million rows, and the
cost grows with the square of the table. The earlier lab run 52031408224 measured 135 ms against 1,925 ms.

## Variance and limitations

- Three repeats on one shared virtual machine. The spread within a case is up to 33% (PostgreSQL verify: 0.91 to
  1.21 s); differences smaller than that between cases are not significant.
- One table, one row shape, one size. Neither server was tuned. Both servers and the client share 4 vCPUs, so
  YugabyteDB's several processes compete with the client.
- YugabyteDB is one node in Docker; a multi-node cluster adds network round trips to every write.
- PostgreSQL ran without TLS, YugabyteDB with TLS; the copy times include that difference.
- No profile was taken; the table says where time goes only by comparison.
