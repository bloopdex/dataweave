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
| 2.x | yes |
| 1.x | no: upgrade to 3.x (the spec and ledger formats are unchanged) |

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
