# ADR-014: Destination keys are proven one-to-one, or warned and enforced at write time

- Status: accepted (2026-12-26)
- Extends ADR-005 (ledger and batches) and ADR-007 (conversions).

**Context.**
- A destination key expression may reference only source key columns, and a source key is unique. So two source
  rows collide on one destination key only if the key expression, or the destination's way of comparing keys, is
  not one-to-one.
- Examples: `lower(code)`; `substr(…)`; a key that leaves out a source key column; text keys copied into a MySQL,
  MariaDB, TiDB or SQL Server column whose case-insensitive collation equates `A` and `a`.
- Relational and MongoDB destinations refuse the second row through their key constraint, inside the batch's
  transaction.
- Redis and Valkey had a gap: the batch script refused keys that already existed, but two rows of one batch with
  the same key both passed that check, and the second write replaced or merged into the first.
- The 3.0 report also named the planner's silence: a collision was found only when the run reached it, after the
  earlier batches were committed.

**Decision.**
1. **Static proof (`plan::KeyMapping`).** The planner proves the key mapping one-to-one when:
   - each destination key column is a source key column, possibly through `text()` of a type with one text form,
     constant `||` affixes, `required()` and the implicit conversions;
   - together they determine every source key column;
   - the destination compares the key type exactly. This uses a descriptor rule, `binary_key_equality`, which is
     false for the MySQL family and SQL Server.

   Anything else is **W103**, a warning in the plan, the dry run and the dashboard. It is not an error: such
   mappings are legitimate when the data has no collisions, and the run enforces the rule either way.
2. **Runtime enforcement, on every destination.** A collision never overwrites and never commits a partial batch:
   - relational and MongoDB destinations rely on their key constraint, inside the batch transaction;
   - the Redis/Valkey destination refuses a batch with a repeated key before the script is sent, and the script
     refuses existing keys.
3. **No preflight scan.** A whole-source pass that collects every destination key needs memory proportional to the
   table, or an external sort. That pass would also only re-establish what the runtime check already guarantees.
   The cost of not doing it: an unproven mapping with colliding data stops partway, and is resumable after the
   mapping is fixed.

**Consequences.**
- Every plan carries `key_mapping` (`weftcheck.plan/v1`, an additive field), and the plan hash covers it.
- The proof assumes each destination column's default comparison: PostgreSQL deterministic collations, SQLite
  `BINARY`. A column declared with a case-insensitive collation is not detected statically, but is still enforced
  at write time.
- With the current expression language, a Redis/Valkey `key` (bytes) can only be copied unchanged, so key-value
  mappings are always proven. The runtime check guards the language growing.

**Revisit when** a connector learns column collations (the proof can then use them), or the expression language
gains functions over bytes.
