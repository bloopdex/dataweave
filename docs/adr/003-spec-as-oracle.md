# ADR-003: The specification is the verification oracle; one canonical model

- Status: accepted (2026-12-26)

**Context.** Existing verifiers compare same-shaped tables or need the transformation restated (research §4). The gap is
the coupling of one typed specification to execution *and* verification.

**Decision.** A compiled `Plan` is the only description of the transformation. The executor applies it; the verifier
re-evaluates it over a fresh read of the source and compares with a read-back of the destination. All engines map into
one canonical schema IR and value model with one canonical encoding, which defines equality for hashing and comparison.
Mappings are restricted to **functional** ones: each destination row is a function of one source row, and the destination
key is a function of the source key only.

**Consequences.** Verification handles renamed, derived, re-typed and re-keyed columns with no extra input. The verifier and
the executor share the evaluator, so evaluator correctness must be established by tests (differential tests against
PostgreSQL). Joins, aggregations into one row and nesting are excluded until they can be given a unique expected destination.

**Alternatives.** Per-engine-pair comparators (n² code, same-shape bias); SQL restatement (DVT/DMS style, duplicated
transformation); relational data-exchange semantics with labelled nulls (no unique expected destination).

**Revisit when** nesting or multi-source targets are taken up (evolution).
