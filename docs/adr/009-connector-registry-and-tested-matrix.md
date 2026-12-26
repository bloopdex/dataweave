# ADR-009: One connector contract, a registry, and a tested compatibility matrix

- Status: accepted (2026-12-26)

**Context.** 2.0 adds MySQL and MariaDB, and SQLite as a source (docs/2.0/database-research.md). The brief forbids a
migration engine per database. It also forbids advertising a path merely because both connectors exist.

**Decision.**
1. **One contract.** New engines implement the existing `Source` and `Destination` traits, and nothing else
   changes. Engine differences stay inside:
   - each adapter's catalog mapping into the canonical model;
   - `plan::convert`'s per-engine range rules, keyed by `Engine`.

   The executor, the verifier and the ledger protocol are shared.
2. **A registry.** `weftcheck-connectors` is the only code that maps an engine to its adapter. The CLI uses it, and
   the server uses it too.
3. **A matrix in code.** `compat::MATRIX` lists each accepted path, with the test that demonstrates it. Spec loading
   refuses any other pair (E003). A path enters the matrix in the same change as its workflow test, and the test
   fails if a listed path names other evidence.
4. **MySQL and MariaDB are separate engines.** They share one adapter crate but have different JSON, UUID and range
   rules. A spec naming the wrong one is refused when connecting.
5. **The ledger lives in the destination schema** for MySQL and MariaDB, in tables `weftcheck_*`. One MySQL server
   often hosts many databases, and a shared ledger would mix their runs. `ledger_schema` is therefore refused for
   these engines.

**Consequences.**
- Adding an engine means three things: an adapter crate, one registry arm, and matrix rows backed by the workflow
  test.
- No dialect layer exists. SQL text is written per adapter, which keeps every statement visible to its
  statement guard.

**Revisit when** an engine cannot offer transactional batches (Cassandra, search indexes). The contract would need
a different idempotence mechanism, and that is a new ADR, not an adapter.
