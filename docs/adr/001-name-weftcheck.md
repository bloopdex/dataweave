# ADR-001: Rename DataWeave to Weftcheck

- Status: accepted (2026-12-26)

**Context.** The intake name was provisional. "DataWeave" is MuleSoft's data-transformation language, in the same
domain as this project's own mapping language; a US word mark DATAWEAVE is registered; `dataweave` is taken on
crates.io, PyPI and npm (research §1.2).

**Decision.** The project is named **Weftcheck** (crate prefix `weftcheck-`, binary `weftcheck`). The repository stays
in the folder `A:\BloopLab\DataWeave`, which the owner created; the folder name is not user-visible in the product.

**Consequences.** All code, documentation and Logseq pages use Weftcheck. A trademark search (USPTO/EUIPO) remains a
pre-public-release task; registry and web checks are not legal clearance.

**Alternatives.** Ferrymark (equally free; less descriptive of the differentiator); Tallyport (close to Tally Solutions);
Truecopy, Provenant (taken).

**Revisit when** a trademark search finds a conflict, before any public release.
