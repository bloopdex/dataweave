# ADR-011: Engine descriptors and declared capabilities

- Status: accepted (2026-12-26)
- Extends ADR-009 (one connector contract, a registry, a tested matrix).

**Context.** 3.0 widens Weftcheck from four relational engines to a broader set of database engines, including
engines that are not relational (docs/3.0/database-research.md). In 2.0, several places knew engines by name:
- the spec loader matched on each engine to parse its endpoint;
- `plan::convert` decided UUID storage, NUL handling and value ranges with `engine == …` checks;
- the CLI and the API printed a matrix with no other information.

Each new engine would have edited all of them, and nothing stated what an engine could or could not do. The brief
says that no engine may be assumed to support the same operations as another.

**Decision.**
1. **One descriptor per implemented engine** (`weftcheck_core::engines::Descriptor`) states, as data:
   - its family and its connector crate;
   - the server versions it is tested against;
   - its source and destination support level;
   - how it is addressed (URL schemes, default port, schema and ledger placement);
   - the authentication methods it implements;
   - its capabilities: catalog discovery, foreign keys, transactional batches, snapshot kind, invariant queries,
     resume, exclusive lock, TLS;
   - its destination value rules: UUID storage, NUL in text, and a per-column value check;
   - least privileges for each role;
   - its mapping strategy, if it is not relational;
   - its limitations.
2. **Readers use the descriptor, not the engine name:**
   - the spec loader parses endpoints from `addressing`, and refuses invariants on engines without
     `invariant_queries` (E009);
   - `plan::convert` applies `rules`;
   - `compat::document()` publishes all of it, so that `weftcheck connectors`, `GET /api/v1/connectors` and the
     dashboard show the same facts.
3. **Evaluated engines that are not implemented are candidates**: data with a status (`planned` or
   `unsupported`) and the reason. Naming one in a spec is refused with that reason (E010), not reported as an
   unknown name.
4. **Support levels** are `supported`, `supported with limitations`, `planned` and `unsupported`.
   - Only the first two can appear on an engine role or a matrix path.
   - A path is listed only with its evidence test.
   - A limited path must say what it does not preserve.
   - A unit test enforces all three rules.

   "Experimental" is not offered: anything not tested end to end is refused rather than run on trust.
5. **Adding an engine** means:
   - adding an `Engine` variant and its descriptor;
   - adding a connector crate that implements `Source` and/or `Destination`;
   - adding one registry arm;
   - adding matrix rows in the same change as the workflow test that proves them.

   The planner, executor, verifier, ledger protocol, CLI, API and dashboard do not change.

**Consequences.**
- Engine-specific behavior that the core still has is limited to SQLite's STRICT check and MySQL's
  transactional-engine check in the planner. Both are preconditions of those adapters' tables, and keyed by
  name.
- The `weftcheck.connectors/v1` document grew additively (`engines`, `candidates`, path `status` and `notes`).
  Existing consumers keep working.
- A capability flag is a promise backed by the connector's tests. A connector without a capability must make the
  operation impossible (refused at spec or plan time), never approximate it.

**Revisit when** an engine needs per-database capabilities, where the same engine differs by server
configuration (for example MongoDB without a replica set has no transactions). The connector then checks the
configuration at connect time and refuses the role. The descriptor still states the requirement.

**Amendment (3.0, ecosystem research).** Candidates have two more statuses, so a reader can tell why an engine
is not available: `evaluated, deferred` (assessed; a named blocker defers it) and `needs research` (a fact the
decision depends on is unverified, usually because testing needs an account). Neither is runnable, and naming one
in a spec is still refused with the reason (E010). docs/3.0/ecosystem-research.md gives each candidate's evidence.
