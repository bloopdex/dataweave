# ADR-002: Rust, CLI over an embeddable library

- Status: accepted (2026-12-26)

**Context.** The core is compiler-shaped (AST, type checker, IR, canonical value model) and the product is a local-first
CLI. Candidates: Kotlin/JVM, Go, Rust (research §14).

**Decision.** Rust, edition 2024, as a Cargo workspace; a `weftcheck-core` library with the CLI as a thin crate.

**Why.** Sum types with exhaustive matching over values, types and syntax trees are the cheapest correctness tool a type
checker has; a single static binary fits local-first use; the BloopLab supply-chain gates (cargo-deny, cargo-vet) exist
from Vaultline. `postgres` and `rusqlite` are mature.

**Trade-offs.** The JVM's JDBC offers far more connectors. Irrelevant for v1 (two engines) and mitigated by small adapter
traits.

**Alternatives.** Kotlin/JVM (best connector breadth; JVM distribution, GraalVM friction with JDBC); Go (static binary,
pgx; no exhaustive matching, third-party decimals).

**Revisit when** more than three planned engines lack a mature Rust driver.
