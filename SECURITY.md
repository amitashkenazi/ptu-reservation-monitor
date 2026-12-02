# Security policy

Report suspected vulnerabilities privately through
[GitHub private vulnerability reporting](https://github.com/amitashkenazi/ptu-reservation-monitor/security/advisories/new).
If private reporting is unavailable, contact the repository owner privately;
do not post secrets, customer snapshots, or exploit details in public issues.

## Boundaries

- Azure collection uses the existing Azure CLI identity, GET-only allowlisted
  public-Azure ARM requests, scoped pagination validation, and no redirects.
- No Azure resource changes, inference, key retrieval, purchasing, RBAC changes,
  hosted API, cloud snapshot writes, or deployment automation are included.
- Application behavior does not reduce the identity's existing Azure
  privileges. Use customer-approved, least-privilege credentials.
- Tokens are held in memory and excluded from normal output and Debug
  formatting. Azure CLI manages its own credential cache.
- Snapshots, HTML, and exports contain sensitive resource metadata and are not
  encrypted by this application. Use approved local permissions, device
  encryption, retention, and sharing controls. Raw response retention is opt-in.
- HTML escapes resource values and embeds its assets. Open reports only from
  trusted sources; a local HTML file is still active browser content.
- Binaries are unsigned. SHA-256 files verify integrity relative to a trusted
  checksum, not publisher identity. Follow OS and organizational approval
  policies; never disable protections to run a download.

CI checks locked Rust dependencies and scans for secrets. These checks are
evidence for the checked commit, not a guarantee of effective Azure
permissions, successful live collection, or absence of all vulnerabilities.
No advisory exceptions are silently accepted.

See [customer access](docs/customer-access.md) for exact operations, permission
boundaries, incomplete-data semantics, and live acceptance steps.
