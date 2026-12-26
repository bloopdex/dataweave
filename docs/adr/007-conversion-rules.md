# ADR-007: Implicit conversions only when total, deterministic and lossless

- Status: accepted (2026-12-26)

**Context.** Databases silently round `numeric(p,s)` and truncate on explicit `varchar(n)` casts (probe P3); SQLite affinity
silently converts values. A canonical model is useful only if it does not erase these differences.

**Decision.** Every destination declares its type system in the canonical model; an assignment converts implicitly only when
the conversion is total, deterministic and lossless, and every implicit conversion appears in the plan. Value-dependent
failures (length, width, precision, enum labels) are runtime-checked by Weftcheck before writing and become row errors.
Lossy conversions must be written (`round`, `float`, `assume_utc`, …). Statically provable scale loss is refused. SQLite
destinations must be STRICT tables, and values are bound with their intended storage class.

**Consequences.** Specs for SQLite are explicit about representation decisions; the database never decides a value silently.

**Revisit when** a destination's type system cannot be described in the canonical model.
