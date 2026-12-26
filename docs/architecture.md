# Architecture

## Shape

One CLI binary over an embeddable library. One process, one connection per side, no service, no daemon, no local
database. State that must survive a crash lives in the destination, next to the data it describes.

```
            spec.toml
                │
        ┌───────▼────────┐     discover      ┌────────────────────┐
        │  spec parser   │◄──────────────────│ source adapter     │  PostgreSQL (read-only sessions)
        └───────┬────────┘                   └─────────▲──────────┘
                │ AST + spans                          │ pages of rows (text)
        ┌───────▼────────┐     discover      ┌─────────┴──────────┐
        │ checker /      │◄──────────────────│ destination adapter│  PostgreSQL | SQLite STRICT
        │ compiler       │                   └─────────▲──────────┘
        └───────┬────────┘                             │ rows + ledger entry, one transaction
                │ Plan (typed, ordered targets)        │
        ┌───────▼────────┐  evaluate + encode  ┌──────┴─────┐
        │ executor       │────────────────────►│  ledger    │ (append-only, inside the destination)
        └───────┬────────┘                     └──────┬─────┘
                │                                     │ rejects, copy-time fingerprints
        ┌───────▼────────┐  own connections,          │
        │ verifier       │◄── one snapshot per side ──┘
        └───────┬────────┘
                ▼
           report (human | JSON)
```

## Crates

| Crate | Responsibility | Depends on |
|---|---|---|
| `weftcheck-core` | canonical model (schema IR, types, values, canonical encoding), spec parsing, expression language (lexer, parser, checker, evaluator), compiler to `Plan`, executor and verifier over adapter traits, ledger and report models, error model | serde, toml, serde_json, bigdecimal, blake3, uuid |
| `weftcheck-postgres` | PostgreSQL source and destination adapter: catalog discovery, paging, batch writes, ledger, TLS | core, postgres, rustls |
| `weftcheck-sqlite` | SQLite destination adapter: catalog discovery of STRICT tables, batch writes, ledger, file lock | core, rusqlite (bundled) |
| `weftcheck-cli` | argument parsing, wiring adapters, rendering, logging, exit codes | all of the above, clap |
| `weftcheck-testkit` (dev only) | starts throwaway PostgreSQL clusters for integration tests | — |

Dependency direction is inward: `core` knows nothing about PostgreSQL, SQLite or the terminal.

## Adapter interfaces (in `core`)

```rust
trait SourceAdapter {
    fn discover(&mut self) -> Result<Dataset>;                       // canonical schema of the source schema
    fn page(&mut self, q: &PageQuery, after: Option<&KeyBound>) -> Result<Vec<SourceRow>>;
    fn begin_snapshot(&mut self) -> Result<()>;                       // verification: one REPEATABLE READ txn
    fn scan_range(&mut self, q: &PageQuery, low, high, sink) -> Result<()>;
    fn query_scalar(&mut self, sql: &str) -> Result<Value>;           // invariants (read-only session)
}
trait DestinationAdapter {
    fn discover(&mut self) -> Result<Dataset>;
    fn ensure_ledger(&mut self) -> Result<()>;
    fn lock(&mut self, migration: &str) -> Result<()>;                // advisory lock / file lock
    fn ledger(&mut self) -> &mut dyn LedgerStore;                     // reads and appends
    fn write_batch(&mut self, batch: &WriteBatch, entry: &BatchEntry) -> Result<()>;  // ONE transaction
    fn begin_snapshot(&mut self) -> Result<()>;
    fn scan(&mut self, table, columns, sink) -> Result<()>;
    fn dangling(&mut self, rel: &RelationshipCheck) -> Result<DanglingReport>;
    fn row_count(&mut self, table) -> Result<u64>;
    fn query_scalar(&mut self, sql: &str) -> Result<Value>;
}
```

The executor and verifier are written once against these traits. Engine-specific behaviour (text formats,
identifier quoting, catalog queries, type mapping) lives in the adapters, each of which maps its native types
**into** the canonical model and declares its own conversion rules.

## Canonical model

- **Schema IR:** `Dataset → Table{columns, primary_key, uniques, foreign_keys} → Column{name, ty: CanonicalType,
  native: String, nullable, default, identity, generated}`.
- **CanonicalType:** `Bool, Int{bits}, Decimal{precision?, scale?}, Float{bits}, Text{max_chars?, fixed},
  Bytes, Date, Time, Timestamp, TimestampTz, Uuid, Json{binary}, Enum{labels}, Opaque`.
- **Value:** `Null, Bool, Int(i64), Decimal(Dec), Float(f64), Text, Bytes, Date(i32 days | ±∞), Time(µs),
  Timestamp(i64 µs | ±∞), TimestampTz(i64 µs UTC | ±∞), Uuid([u8;16]), Json`. Calendar arithmetic is the
  proleptic Gregorian civil-from-days algorithm, so the full PostgreSQL date range is representable without
  a date library.
- **Canonical encoding:** a tagged, length-prefixed byte encoding per value (decimals normalized, floats with
  `-0 → 0` and one NaN, JSON with sorted keys and decimal numbers). Hashing and equality use it; it is the single
  definition of "equal" in the system.

## Compiler

`spec text → TOML document (with spans) → AST per expression → checked IR (types, nullability, bounds) → Plan`.
The checker aggregates every diagnostic; nothing runs if any error exists. A `Plan` is deterministic: the same spec
and the same catalogs give the same plan and the same plan hash.

## Executor

Per target in topological order:

```
resume point ← ledger (highest committed batch of this run and target)
loop:
  rows ← source.page(after = resume point, limit = batch_size)      # REPEATABLE READ READ ONLY txn
  if rows empty: ledger.append(target_completed); break
  for row: filter → evaluate → convert/runtime-check → (write row | reject | fail)
  destination.write_batch(rows, ledger entry{seq, low, high, counts, source fingerprint})   # one txn
  resume point ← high
```

Preflight before the first batch: both catalogs discovered, plan compiled, spec hash and the fingerprint of the
referenced schema objects compared with an existing incomplete run (resume) or recorded for a new run; destination
targets must be empty for a new run unless allowed; a migration lock is taken (PostgreSQL session advisory lock —
released by the server if the process dies; SQLite: an OS file lock beside the database).

Transient failures (connection loss, serialization failure, too many connections) are retried with bounded
exponential backoff by reconnecting and re-reading the resume point. Everything else is a typed error that stops the
run, which can be resumed after the cause is fixed.

## Ledger (in the destination, append-only)

| Table | Contents |
|---|---|
| `ledger_meta` | ledger format version (1) |
| `runs` | run id, created at, spec hash, spec text (no secrets), tool version, redacted endpoint descriptions, schema fingerprint, fingerprint key |
| `run_events` | run id, time, event (`started`, `resumed`, `target_completed`, `completed`, `abandoned`, `verified`, `verification_failed`), detail |
| `batches` | run id, target, seq, low key, high key, rows read / written / filtered / rejected, source fingerprint, committed at |
| `rejects` | run id, target, source key, reason code, message (never values) |
| `verifications` | run id, time, outcome, report (JSON) |

PostgreSQL: schema `weftcheck` (configurable). SQLite: tables `weftcheck_*`. Status is derived from events; nothing
is ever updated or deleted.

## Verifier

Described in [verification.md](verification.md). It needs from the adapters only: a snapshot, a range scan of the
source, a full scan of a destination table, an anti-join count for relationships, and scalar queries for invariants.

## Errors and diagnostics

One `Error` type with a `kind` (`InvalidSpec`, `Precondition`, `Connection`, `Database`, `RowError`, `Ledger`,
`Internal`), a message, an optional hint, and the exit code it maps to (2 for spec/precondition, 3 for execution).
Spec diagnostics carry `file:line:col`, a code (`E0xx` spec file, `E1xx` mapping, `W1xx` warnings; see diagnostics.md), a message and a hint.

## Observability

Events (`run_started`, `batch_committed`, `target_completed`, `retry`, `verification_finished`, …) are emitted to
stderr as human lines or JSON lines (`--log json`). Metrics in outputs:
- run summary (`run --no-verify --json`): rows read, written, filtered and rejected, and batches per target, plus
  `copy_duration_ms`;
- `history`: batches, written rows and rejected keys per target, and the last verification outcome;
- verification report: expected and actual rows, mismatched buckets and discrepancies per target, plus
  `verification_duration_ms`.

## Security boundaries

See [security.md](security.md). In short: the source is read in read-only transactions; the destination adapter can
issue only `SELECT`, `INSERT` and `CREATE … IF NOT EXISTS` for its ledger (enforced by a statement guard and tests);
passwords come from environment variables and are redacted at one boundary; row values are excluded from logs and reports
(keys are not; see security.md for the stated exceptions).
