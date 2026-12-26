# ADR-004: TOML specifications with a purpose-built, total expression language

- Status: accepted (2026-12-26)

**Context.** Mappings need derived values, conditionals and explicit conversions, typed against the canonical model and
checkable before running (research §11).

**Decision.** Specifications are TOML; destination columns are expressions in a small language: no loops, no recursion, no
user functions, no I/O; exact decimals; null-strict functions; nullability, Int width, Decimal scale and Text length tracked
statically; diagnostics with `file:line:col` pointing into expressions; all diagnostics aggregated.

**Why TOML over YAML.** YAML's implicit typing (`no` → false, `010`, bare dates) is a data-integrity hazard in a tool whose
purpose is not changing values silently. TOML is strict and the `toml` crate exposes spans.

**Alternatives.** Embedded Lua/Rhai/JS (Turing-complete, non-deterministic, uncheckable); CEL (no decimal, no zone-less
timestamp, no Rust checker); SQL fragments (engine-bound); Rust closures (not declarative).

**Revisit when** users need constructs the language cannot express without losing totality.
