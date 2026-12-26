# ADR-005: Append-only ledger in the destination; effectively-once batches

- Status: accepted (2026-12-26)

**Context.** Resuming after a crash must neither duplicate nor skip rows. A separate checkpoint store cannot commit
atomically with the data, which leaves the "did my COMMIT land?" ambiguity (research §7.4).

**Decision.** The ledger lives in the destination (PostgreSQL schema `weftcheck`, SQLite tables `weftcheck_*`). Each batch's
rows and its ledger row commit in one transaction. Writes are insert-only. The ledger is append-only: status is derived from
events. Concurrent runs are excluded by a PostgreSQL session advisory lock or an OS file lock (both released when the process
dies).

**Guarantee (exact wording used everywhere).** For a transactional destination hosting the ledger, every batch's effect is
applied at most once at any time and exactly once after a completed run. Delivery is at-least-once; the effect is
effectively-once. Cross-batch consistency of the copy requires a quiescent source; verification detects violations.

**Consequences.** Weftcheck needs `CREATE` on one destination schema (or a pre-created ledger). Non-transactional destinations
would need a different guarantee and are out of scope.

**Alternatives.** Local SQLite checkpoint + upserts (overwrites user data; at-least-once effect); one exported snapshot for the
whole run (dies with the process — the pgcopydb `--not-consistent` trade-off).

**Revisit when** a non-transactional destination is added.
