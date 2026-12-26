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
| `weftcheck-core` | canonical model, engine descriptors (`engines`), spec parsing, expression language, compiler to `Plan`, executor and verifier over the adapter traits, compatibility matrix, ledger and report models, error model | serde, toml, serde_json, bigdecimal, blake3 |
| `weftcheck-postgres` | PostgreSQL source and destination: catalog discovery, keyset paging, batch writes, ledger, TLS | core, postgres, rustls |
| `weftcheck-mysql` | MySQL and MariaDB source and destination | core, mysql |
| `weftcheck-sqlite` | SQLite source and destination (STRICT tables) | core, rusqlite (bundled) |
| `weftcheck-connectors` | the registry: the only code mapping an engine to its adapter | core and every adapter |
| `weftcheck-cli` | the `weftcheck` command | core, connectors, clap |
| `weftcheck-server` | `weftcheck-server`: HTTP API, accounts, sealed credentials, jobs, schedules, the dashboard | core, connectors, axum, rusqlite |
| `weftcheck-testkit` (dev only) | starts throwaway database servers for integration tests | — |

Dependency direction is inward: `core` knows no database, terminal or network.

## Engine descriptors (ADR-011)

Every implemented engine has a `Descriptor` in `weftcheck_core::engines`. It states, as data:
- the engine's family (relational, document, key-value, and so on);
- whether it can be a source and a destination, and how well;
- how a spec addresses it;
- the authentication methods it implements;
- its **capabilities**: catalog discovery, foreign keys, transactional batches, snapshot kind, invariant queries,
  resume, exclusive lock, TLS;
- its destination value rules;
- least privileges for each role;
- its mapping to the canonical model, if it is not relational (ADR-012);
- its limitations.

The spec loader, `plan::convert`, the compatibility matrix, `weftcheck connectors`, `GET /api/v1/connectors` and
the dashboard all read descriptors. None of them assumes that two engines behave alike. Engines that were evaluated
but are not implemented are `CANDIDATES` with a status and a reason, and naming one is refused with that reason.

Adding an engine means:
- an `Engine` variant and its descriptor;
- a connector crate implementing `Source` and/or `Destination`;
- one registry arm in `weftcheck-connectors`;
- matrix rows added in the same change as the workflow test that proves them.

The executor, the verifier, the ledger protocol, the CLI, the API and the dashboard do not change.

## Adapter interfaces (in `core::adapter`)

`Source`:
- `discover`;
- keyset `page`s in the source's key order;
- `key_is_unique`;
- a read-only snapshot (`begin_snapshot`/`end_snapshot`), with range `scan`s and `query_scalar` inside it;
- `reconnect`.

`Destination`:
- `discover`;
- the run `lock`;
- `ensure_ledger` and the ledger reads and appends;
- `write_batch`, which commits rows, rejects and the batch record in **one** transaction;
- a snapshot with `scan`, `dangling` and `query_scalar`;
- `reconnect`.

The executor and verifier are written once against these traits. Engine-specific behaviour lives in the adapters
and in their descriptors: text formats, identifier quoting, catalog queries, type mapping, value rules.
Each adapter maps its native types **into** the canonical model.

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
