# Verification

`weftcheck verify` establishes, for each target, whether the destination table equals the mapping applied to
the source — and, when it does not, exactly where it differs and whether the source or the destination changed.

## What is compared

For a target `T` with filter `p`, destination key function `k` and row function `f`:

```
expected(T) = { encode_dest(f(s)) : s ∈ source table, p(s) is true, k(s) ∉ rejected(T) }
actual(T)   = { decode_dest(d)    : d ∈ destination table }
```

`expected` is computed by re-reading the source and re-evaluating the compiled specification. `actual` is read back
from the destination through its own types. Verification passes when the two **multisets** are equal.
A multiset (not a set) comparison is what makes duplicates visible.

## Algorithm

1. **Snapshots.** One `REPEATABLE READ READ ONLY` transaction on the source and one on the destination. Each side is
   read at one consistent point in time. Verification holds no state that must survive a crash; it restarts from the
   beginning.
2. **Source pass.** Stream the source in key order, split at the ledger's recorded batch boundaries (the database
   compares the keys, never the client). For each row: apply the filter (count exclusions), skip keys rejected during
   the run (count them), evaluate and encode for the destination, then
   - `h = BLAKE3_keyed(K, target ‖ encoded key ‖ encoded row)` — `K` is a fresh random key per verification;
   - bucket `b = BLAKE3_keyed(K, encoded key) mod B`;
   - `count[b] += 1; sum[b] += h (mod 2^256)`.
   Also recompute each batch range's **source fingerprint** with the run's fingerprint key and compare it with the
   one recorded at copy time.
3. **Destination pass.** Stream the destination table (any order), decode with the destination's types, and hash into
   the same buckets.
4. **Compare.** Equal `count` and `sum` in every bucket ⇒ the content check passes.
5. **Drill-down.** For unequal buckets (up to a cap), rescan both sides inside the same snapshots, keep only rows
   falling in those buckets, and classify every key:
   - **missing** — expected, absent from the destination;
   - **extra** — present in the destination with no source preimage;
   - **duplicate** — present more than once in the destination;
   - **changed** — present on both sides with different values; the differing columns are named.
6. **Relationships.** For every relationship the plan preserves (by `ref()` or raw key copy) and every foreign key
   declared on a destination target, count destination rows whose non-NULL reference has no parent row — with a
   destination query, independent of any record Weftcheck keeps.
7. **Invariants.** Run each declared `[[invariant]]` pair and compare the scalars canonically.
8. **Report** each guarantee as `passed`, `failed` or `not established`, with its reason.

## Drift

When a range's source fingerprint differs from the copy-time fingerprint, the source changed after that range was
copied. Discrepancies inside such a range are reported as **source drift**, not as destination defects, and the
target cannot be verified until a new run copies the current source. Rows beyond the last recorded batch boundary are
reported as source rows added after the copy.

## Why buckets

On success, memory is `O(B)` regardless of table size, and each side is read once. On failure, the drill-down holds
only the rows of mismatched buckets, bounded by the cap; beyond the cap the report gives the number of mismatched
buckets as a lower bound on the number of discrepant rows instead of an exhaustive list. This is the structure
data-diff and pg_comparator use for range checksums; the difference is that `expected` is computed from the
specification, so the two sides need not have the same shape.

## Strength of the result

- The additive multiset hash with a secret per-verification key is multiset-collision resistant under the
  pseudorandomness of keyed BLAKE3 (Clarke et al., ASIACRYPT 2003, MSet-Add-Hash). For two different multisets in one
  bucket to collide, a 256-bit sum must coincide; the report states the check as "content equal (keyed multiset hash,
  256-bit)".
- **Independence.** Verification does not use the executor's write path, the ledger's row counts, or the destination's
  coercions — those are what it checks. It does use the same compiled specification and the same evaluator: a defect in
  the *meaning* of an expression would affect both. That risk is addressed by tests (differential tests of the
PostgreSQL-compatible functions and operators against PostgreSQL itself, property tests of the expression pipeline,
and a seeded fault corpus; see testing.md), not by verification.
- **Concurrency.** A writer active on either database during verification can cause reported discrepancies; it cannot
  make Weftcheck report a pass for data that differs within its snapshots.
