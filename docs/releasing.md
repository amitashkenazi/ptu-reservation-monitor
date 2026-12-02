# Builds and releases

No signing identity, Azure login, tenant, subscription, deployment, or customer
data is needed to build or package this CLI.

The standalone workspace uses SQLx 0.9.1 with patched bundled SQLite,
URL 2.5.9+, and Jiff UTC timestamps instead of the original unmaintained
Chrono dependency. Snapshot fields remain RFC 3339 strings, and migration
SQL/checksums are preserved. UTC output uses `Z`; older `+00:00` snapshots
remain readable. The minimum Rust version is 1.94.

## Local checks and packaging

Python 3.11+ is required for delivery scripts (not for customer operation).
Run formatting, strict Clippy, workspace tests, and a locked release build:

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --release -p ptu-cli
python3 scripts/test-audit.py
python3 scripts/test-delivery.py
```

An explicit integration check uses installed Azure CLI without signing in:

```bash
cargo test --locked -p ptu-azure installed_azure_cli_returns_version -- --ignored
```

On Apple Silicon, package and smoke-test the native binary:

```bash
python3 scripts/package.py --target aarch64-apple-darwin --binary target/release/ptu
python3 scripts/smoke-release.py dist/ptu-reservation-monitor-0.1.0-aarch64-apple-darwin.tar.gz
```

Use `x86_64-apple-darwin` on Intel macOS. On Windows PowerShell:

```powershell
python scripts/package.py --target x86_64-pc-windows-msvc --binary target/release/ptu.exe
python scripts/smoke-release.py dist/ptu-reservation-monitor-0.1.0-x86_64-pc-windows-msvc.zip
```

Packaging rejects a non-native target, mismatched binary version, or existing
artifact. Each archive contains one executable, customer documentation, license,
and permission templates. SHA-256 files identify the exact archive contents.
The smoke check verifies the checksum, extracts the archive into a path with
spaces, clears Azure/cloud configuration and removes Azure CLI/Node from PATH,
seeds a synthetic local snapshot, generates text/JSON/CSV/printable HTML,
and exercises exact-snapshot reads, overwrite guards, and snapshot deletion.
Temporary data is removed automatically. `--output-directory <fresh-path>`
retains a synthetic HTML report for inspection; its test database is emptied
by the deletion check.

## Native CI

The reusable CI workflow runs on `macos-15` (Apple Silicon),
`macos-15-intel` (Intel), and `windows-2022` (x64). It checks formatting,
strict Clippy, workspace tests, installed Azure CLI invocation, delivery-script
tests, a locked release build, and the archive smoke workflow.
macOS builds set `MACOSX_DEPLOYMENT_TARGET=13.0`.

A separate Ubuntu job audits the lockfile with cargo-audit and scans for secrets.
These checks do not build a Linux release. Advisory warnings/errors fail closed.
Changes to dependencies should resolve advisories rather than silently ignore
them. Cargo and GitHub Actions updates are proposed by Dependabot.

## Publishing

Publication requires an explicit maintainer action:

1. Update `workspace.package.version` in `Cargo.toml`, refresh `Cargo.lock`,
   adjust versioned documentation examples, and pass CI on the intended commit.
2. With maintainer approval, push that commit and a matching `v<version>` tag.
   The workflow rejects tag/version mismatches.
3. The tag workflow calls all CI/security jobs and downloads only their binary
   artifacts. Publication runs only after every required job succeeds. It
   verifies exactly the three expected archives and their SHA-256 files,
   writes `SHA256SUMS`, and creates the GitHub release with those assets.

The publish job alone has `contents: write`; build/check jobs use read-only
repository permissions. The workflow never installs Azure resources or uses
customer credentials. A local implementation is not evidence that native
GitHub jobs or live customer acceptance have run. See the separate
[customer acceptance checklist](customer-access.md#live-customer-acceptance-checklist).

Binaries are unsigned and not notarized. Code signing, notarization, automatic
updates, package-manager distribution, Linux assets, and installers are outside
the current scope.
