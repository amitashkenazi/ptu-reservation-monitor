# PTU Reservation Monitor

Inventory, analyze, and monitor Azure OpenAI provisioned throughput (PTU)
deployments and reservation coverage with a standalone CLI and printable reports.

Run it on your own machine, using your own Azure CLI login. Collection reads
Azure Resource Manager metadata and utilization only: it never changes Azure
resources, retrieves account keys, runs inference, or purchases reservations.
Snapshots and generated reports stay in local files.

No web server, dashboard, Node.js, Docker, Azure deployment, managed identity,
or cloud storage is required.

## Install

Download an archive and its `.sha256` file from
[Releases](https://github.com/amitashkenazi/ptu-reservation-monitor/releases).
Release assets become available when a maintainer publishes a version tag.

| Machine | Archive suffix |
| --- | --- |
| macOS 13+ Apple Silicon | `aarch64-apple-darwin.tar.gz` |
| macOS 13+ Intel | `x86_64-apple-darwin.tar.gz` |
| Windows 10/11 x64 | `x86_64-pc-windows-msvc.zip` |

### macOS

For version `0.1.0` on Apple Silicon (use the Intel suffix on an Intel Mac):

```bash
shasum -a 256 -c ptu-reservation-monitor-0.1.0-aarch64-apple-darwin.tar.gz.sha256
tar -xzf ptu-reservation-monitor-0.1.0-aarch64-apple-darwin.tar.gz
cd ptu-reservation-monitor-0.1.0-aarch64-apple-darwin
./ptu --version
```

Run `./ptu` from this folder or copy it into a directory on your own `PATH`.
Archives are unsigned and not notarized. macOS may require approval through
System Settings > Privacy & Security. Follow your organization's policy; do not
disable operating-system protections. Checksums detect corruption but do not
replace a trusted download source or code signing.

### Windows PowerShell

```powershell
$archive = "ptu-reservation-monitor-0.1.0-x86_64-pc-windows-msvc.zip"
$expected = ((Get-Content "$archive.sha256") -split '\s+')[0]
if ((Get-FileHash $archive -Algorithm SHA256).Hash -ine $expected) {
    throw "Checksum mismatch"
}
Expand-Archive $archive -DestinationPath .
Set-Location ptu-reservation-monitor-0.1.0-x86_64-pc-windows-msvc
.\ptu.exe --version
```

Keep using `.\ptu.exe` or add its folder to your user `PATH`. SmartScreen may
warn about this unsigned executable; follow your organization's approval policy.
The [Microsoft Visual C++ x64 runtime](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist)
may be required if Windows reports a missing runtime DLL.

## Sign in and generate a report: discovery mode

**No tenant ID required.** The interactive discovery guide lists accessible
tenants and subscriptions from your Azure CLI login so you can select them
without looking up or entering their IDs.

Install [Azure CLI](https://learn.microsoft.com/cli/azure/install-azure-cli) and
sign in as a customer-approved identity with read access:

```bash
az login
./ptu analyze
```

On Windows, run `.\ptu.exe analyze` after `az login`.
Use an ordinary interactive terminal, not redirected input, for the guide.
If you are already signed in, just run `./ptu analyze`. To sign in to a specific
tenant instead, optionally use `az login --tenant <tenant-id>`.

The guide selects a tenant and enabled subscriptions, offers reservation-order
discovery or explicit order IDs or inventory-only mode, and requires final
confirmation. Reservation discovery can list orders outside the inventory
subscriptions; the guide displays the discovered order IDs before approval.
Declining or cancelling does not start collection.

Analysis saves `ptu.db`, prints its findings, and writes
`ptu-report-<snapshot-uuid>.html` in the current working directory. Open the HTML
file in a browser and use **Print / Save as PDF**. Reports embed their assets and
work offline; there is no server to start.

## Explicit scope and automation

The following examples use `ptu` on `PATH`. Substitute `./ptu` or `.\ptu.exe`
when running directly from an extracted archive. Replace placeholder values
before execution.

```bash
# Start with inventory only; reservation coverage remains unknown.
ptu analyze --subscription <subscription-id> --inventory-only --html inventory.html

# Read only approved reservation orders (repeat flags for multiple IDs).
ptu analyze --subscription <subscription-id> --reservation-order <order-uuid> --html report.html

# Narrow inventory to one resource group and account.
ptu analyze --subscription <subscription-id> --resource-group <group> --account <account> --inventory-only

# Opt into dated retail price estimates; these are not actual billing.
ptu analyze --subscription <subscription-id> --reservation-order <order-uuid> --pricing published

# Choose a local database; quote paths containing spaces.
ptu --database "customer reports/snapshots.db" analyze --subscription <subscription-id> --inventory-only
```

The same options work in PowerShell:

```powershell
.\ptu.exe analyze --subscription <subscription-id> --inventory-only --html inventory.html
.\ptu.exe analyze --subscription <subscription-id> --reservation-order <order-uuid> --html report.html
.\ptu.exe analyze --subscription <subscription-id> --reservation-order <order-uuid> --pricing published
.\ptu.exe --database "customer reports/snapshots.db" analyze --subscription <subscription-id> --inventory-only
```

Explicit `--subscription` or `--all-subscriptions` runs without prompts unless
`--guided` is supplied. `--all-subscriptions` is an explicit opt-in to every
enabled subscription visible in the selected tenant. Without `--inventory-only`
or explicit `--reservation-order` flags, non-interactive collection discovers
**all reservation orders visible to the identity**, not just orders associated
with the selected inventory subscriptions.

`--tenant` selects the tenant; repeated `--subscription` flags select a subset.
`AZURE_TENANT_ID` and `AZURE_SUBSCRIPTION_ID` can provide defaults.
`PTU_DATABASE` supplies the database path; `--database` overrides it.
There are no Blob storage or managed-identity modes.

## Saved reports and snapshots

These commands use local snapshots only. No Azure CLI login, network, Node.js,
browser installation, or dashboard assets are needed to generate a report.

```bash
ptu report
ptu report --html report.html
ptu report --snapshot <snapshot-uuid> --html historical.html
ptu report --html report.html --overwrite
ptu report --format json > report.json
ptu report --format csv > deployments.csv
ptu report --pricing published --html priced.html
ptu snapshots
ptu snapshots --limit 10
ptu snapshots show <snapshot-uuid>
ptu snapshots delete <snapshot-uuid>
```

PowerShell examples:

```powershell
.\ptu.exe report --snapshot <snapshot-uuid> --html historical.html
.\ptu.exe report --format json | Out-File -Encoding utf8 report.json
.\ptu.exe report --format csv | Out-File -Encoding utf8 deployments.csv
.\ptu.exe snapshots
.\ptu.exe snapshots show <snapshot-uuid>
.\ptu.exe snapshots delete <snapshot-uuid>
```

The latest snapshot is the default. `collect --subscription <id> --inventory-only`
saves a snapshot without generating HTML; `collect --json` also prints the
normalized snapshot. `snapshots show` exports the full saved snapshot, including
utilization and raw payloads if explicitly retained. `report --format json`
exports coverage, reservation review, deployment metadata, and optional pricing;
CSV is deployment coverage only. Neither format is a full snapshot export.

HTML files are never replaced unless `--overwrite` is supplied. HTML output
cannot target the snapshot database, a directory, or a symbolic link. Snapshot
deletion changes local files only and is permanent.

## Interpreting results

- **Unknown is not uncovered.** Missing permissions, skipped reservation reads,
  or incomplete metadata qualify the results. Empty inventory is not evidence
  of full coverage.
- **Unallocated is scoped.** A reservation unallocated in this inventory might
  cover deployments outside the selected scope. Recommendations are review
  suggestions, never Azure changes.
- **Utilization is separate evidence.** Collection saves the preceding seven
  days of deployment metrics where available, including in inventory-only
  mode. Missing or denied metrics are not proof of idle capacity. The existing
  HTML report focuses on coverage and reservation-reported utilization; full
  deployment metric series are available through `snapshots show`.
- **Pricing is optional modeling.** `--pricing published` uses the dated USD
  price cards in `shared/retail-prices.json`, not a live lookup or actual
  customer contract. Reports state the source date. `--hours` overrides the
  modeled default of 730 when pricing is enabled. `--pricing-file <path>`
  accepts the versioned schema described in [pricing](docs/pricing.md).
  Deployment CSV does not support pricing; use text or JSON.

Unexpected collection failures make `analyze` return a nonzero exit code,
while saving a partial snapshot and HTML report when possible. Authentication
or output-validation failures may prevent any snapshot/report from being
created. Intentional inventory-only collection is not itself a failure.
For compatibility, `collect` can return success after saving partial data:
inspect snapshot diagnostics rather than treating its exit code as proof
that all reads succeeded. Use `analyze` for automated report runs needing
partial-collection failure signaling.

Reports go to stdout; progress and diagnostics go to stderr. Color is disabled
when output is redirected; `NO_COLOR=1` also disables it. CLI usage errors return
exit code 2; runtime errors return 1.

## Permissions and troubleshooting

See [customer access](docs/customer-access.md) for exact read operations,
scoping, reservation permissions, and a live customer acceptance checklist.
The tool does not grant itself permissions or reduce those of an existing
Owner/Contributor login. Prefer a dedicated least-privilege identity.

| Symptom | Action |
| --- | --- |
| Azure CLI missing or cannot start | Install official Azure CLI, reopen the terminal, and check `az version`; on Windows its Python runtime must remain beside the standard launcher |
| Login expired or wrong tenant | Run `az login --tenant <tenant-id>` separately; check `az account show` |
| Reservation reads denied | Obtain separate order-scoped reservation permissions, or explicitly use `--inventory-only` and retain unknown coverage |
| Account discovery denied | Match flags to approved account/resource-group scope; do not elevate to Contributor |
| No deployments found | Verify subscription, resource group, account, and provisioned deployment SKU |
| Output already exists | Choose another path or intentionally use `--overwrite` |
| No snapshots found | Run `analyze` or `collect` against an approved scope first, or select the correct `--database` |
| Guide requires an interactive terminal | Supply explicit scope flags for scripts, or run the guide directly in a terminal |

Databases, reports, exports, and diagnostics contain sensitive resource metadata.
They are not encrypted by the application. Apply customer-approved filesystem,
device encryption, retention, and sharing controls. Raw Azure payload retention
is off by default; `--retain-raw` opts in for troubleshooting. See [SECURITY.md](SECURITY.md).

## Build and develop

Requires stable Rust 1.94+ and a native C toolchain for bundled SQLite and TLS.
macOS needs Xcode Command Line Tools; Windows needs Visual Studio Build Tools
with Desktop development with C++ and the Windows SDK. Customers using binary
archives do not need Rust or a SQLite installation.

```bash
cargo build --locked --release -p ptu-cli
./target/release/ptu --version
./target/release/ptu analyze
```

On Windows, use `.\target\release\ptu.exe`. Source builds can work on Linux, but
Linux binaries and native Linux acceptance are not part of this release matrix.

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
python3 scripts/test-audit.py
python3 scripts/test-delivery.py
```

Native CI covers macOS Apple Silicon, macOS Intel, and Windows x64, including
the packaged binary's offline report workflow. See [releasing](docs/releasing.md)
for packaging commands and release gates.

This is an MIT-licensed standalone extraction of the CLI/reporting portions of
`microsoft/ptu-managment`; original Microsoft license notices are retained.
