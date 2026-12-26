# ADR-008: No DDL, no destructive statements

- Status: accepted (2026-12-26)

**Context.** The Migrail boundary (research §5) and the safety rules (never overwrite user data, nothing destructive by
default).

**Decision.** Weftcheck never creates, alters or drops user objects. Against the destination it issues only `SELECT`,
`INSERT`, and `CREATE SCHEMA/TABLE IF NOT EXISTS` for its own ledger; against the source, only `SELECT` inside read-only
transactions plus session `SET`s. A statement guard in each adapter rejects anything else, and tests assert it. New runs refuse
non-empty target tables unless `allow_nonempty_destination = true`, and even then a key conflict is an error.

**Consequences.** Users create destination schemas with their own schema tooling (which Migrail can analyze). Re-running a
migration from scratch requires the user to empty the targets — a deliberate, visible step outside Weftcheck.

**Revisit when** a reset workflow is requested; it would need an explicit, confirmed, separately-tested command.
