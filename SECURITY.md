# Security Policy

## Supported versions

| Version | Supported |
| --- | --- |
| `0.1.x` | Yes |

## Reporting a vulnerability

If you discover a security vulnerability in Omnia — including issues in `.omnia` / `.opart` / `.olib` parsing, the `omnia serve` and `omnia mcp` agent interfaces, plugin handling, or the bundled `ngspice` worker — please **do not** open a public issue with exploit details.

Instead, report it privately via GitHub's security advisory flow:

1. Go to the **Security** tab of <https://github.com/Reid-Engineered/omnia/security/advisories/new> and open a private security advisory.
2. Include:
   - Affected Omnia version (`omnia version` or commit SHA) and platform
   - Clear reproduction steps or a minimal proof-of-concept file
   - Potential impact and any suggested mitigation

We will acknowledge receipt, investigate, and coordinate a fix and disclosure timeline with you.

## Package verification

Release packages (`0.1.0`) are currently unsigned and distributed with SHA-256 checksums (`SHA256SUMS.txt`). Always verify download checksums against the GitHub release before installing or clearing OS quarantine flags; see [`docs/release/QUICKSTART.md`](docs/release/QUICKSTART.md).
