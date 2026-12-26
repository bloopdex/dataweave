# ADR-006: Keyed bucketed multiset hashing with drill-down

- Status: accepted (2026-12-26)

**Context.** Verification must be exact, bounded in memory, and able to name discrepant keys, for tables of any size and any
key mapping (the client cannot sort destination keys in the source's order).

**Decision.** See [verification.md](../verification.md): per-row keyed BLAKE3 digests summed mod 2^256 and counted per bucket
of the key digest, both sides read in one snapshot each; mismatched buckets drilled down (capped) to classify missing, extra,
duplicate and changed keys. A fresh random key per verification (MSet-Add-Hash, Clarke et al. 2003).

**Why not alternatives.** An in-memory map of every key is O(n) memory; sorting both sides needs an external sort; XOR
aggregation cancels duplicates; unkeyed sums give no guarantee against crafted data.

**Consequences.** Success costs one read of each side and O(B) memory; failure costs a second read of each side.

**Revisit when** measurements (Phase 8) show the second read or the bucket count to be a bottleneck.
