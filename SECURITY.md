# Security policy

## Reporting a vulnerability

Please report vulnerabilities privately: on GitHub, open **Security → Report a vulnerability** for this repository
(private vulnerability reporting). Do not open a public issue for a vulnerability.

Include the version (`weftcheck --version` or `weftcheck-server --version`), the steps to reproduce, and what you
expected. Never include real credentials or real row data: use a reproduction with test data.

You get an acknowledgement within 7 days. A fix is released as a patch version, and the advisory is published
when the fix is available.

## Supported versions

| Version | Supported |
|---|---|
| 3.x | yes |
| 2.x | yes: security fixes on the `release/2.0` branch (2.0.1 is the latest) |
| 1.x | no: upgrade to 3.x (the spec and ledger formats are unchanged) |

## Published advisories

| Advisory | Affected | Fixed | Severity |
|---|---|---|---|
| [GHSA-c3c3-hqrr-vmj5](https://github.com/bloopdex/dataweave/security/advisories/GHSA-c3c3-hqrr-vmj5): an Operator could make `weftcheck-server` send one of its environment variables as a database password | 2.0.0 | 2.0.1, 3.0.0 | Medium (CVSS 3.1 6.5) |

The investigation is in [docs/security/2.0-body-composition.md](docs/security/2.0-body-composition.md).

## Scope

These are in scope:
- the CLI;
- `weftcheck-server` and its API;
- the dashboard;
- the container image;
- the release archives.

[docs/security.md](docs/security.md) describes:
- what Weftcheck does with database credentials and data;
- the server's authentication, authorization and transport rules;
- the least-privilege setup;
- the security review that was carried out.
