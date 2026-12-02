#!/usr/bin/env python3
"""Exercise an extracted customer archive entirely offline using synthetic data."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tarfile
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def smoke(archive, output_directory=None):
    archive = archive.resolve(strict=True)
    checksum = archive.with_name(archive.name + ".sha256").read_text(encoding="utf-8")
    digest, filename = checksum.strip().split(maxsplit=1)
    check(filename == archive.name, "Checksum names a different archive")
    check(hashlib.sha256(archive.read_bytes()).hexdigest() == digest, "Checksum mismatch")
    with tempfile.TemporaryDirectory(prefix="ptu archive ") as temporary:
        extracted = Path(temporary)
        if archive.suffix == ".zip":
            with zipfile.ZipFile(archive) as source:
                source.extractall(extracted)
        else:
            with tarfile.open(archive) as source:
                source.extractall(extracted, filter="data")
        executables = list(extracted.glob("*/ptu.exe")) + list(extracted.glob("*/ptu"))
        check(len(executables) == 1, "Expected exactly one packaged executable")
        executable = executables[0]
        work = Path(output_directory) if output_directory else extracted / "offline reports"
        work.mkdir(parents=True, exist_ok=True)
        database = work / "customer snapshots.db"
        html = work / "customer report #1.html"
        check(not database.exists() and not html.exists(), "Use a fresh output directory")
        environment = os.environ.copy()
        for key in list(environment):
            if key.startswith(("AZURE_", "PTU_", "IDENTITY_")) or key == "RUST_LOG":
                del environment[key]
        environment["PATH"] = str(work / "no azure cli or node")
        environment["NO_COLOR"] = "1"

        def run(*arguments, success=True):
            result = subprocess.run(
                [str(executable), "--database", str(database), *arguments],
                cwd=work, env=environment, capture_output=True, text=True,
            )
            check((result.returncode == 0) == success, result.stderr or result.stdout)
            return result

        check(run("--version").stdout.startswith("ptu "), "Missing version")
        run("snapshots")
        fixture = json.loads((ROOT / "tests/fixtures/report-snapshot.json").read_text())
        with sqlite3.connect(database) as connection:
            connection.execute(
                """INSERT INTO snapshots
                (id,collected_at,tenant_id,subscription_id,deployment_count,
                 reservation_count,error_count,total_required,total_covered,
                 snapshot_json,subscriptions_json)
                VALUES (?,?,?,?,?,?,?,?,?,?,?)""",
                (fixture["id"], fixture["collectedAt"], fixture["tenantId"],
                 fixture["subscriptions"][0]["id"], 1, 1, 0, 100, 60,
                 json.dumps(fixture), json.dumps(fixture["subscriptions"])),
            )
        report = json.loads(run("report", "--format", "json").stdout)
        check(report["totalCovered"] == 60 and report["totalUncovered"] == 40, "Coverage drift")
        csv = run("report", "--format", "csv").stdout
        check("synthetic-deployment,Partial,100,60,40" in csv, "CSV coverage drift")
        run("report", "--snapshot", fixture["id"], "--pricing", "published", "--html", str(html))
        content = html.read_text(encoding="utf-8")
        check(fixture["id"] in content, "Wrong snapshot in report")
        check("&lt;script&gt;" in content and "<script>untrusted" not in content, "Unsafe HTML")
        check("<script src=" not in content and "<link " not in content, "External report assets")
        check("PTU Reservation Monitor" in content and "@media print" in content, "Missing printable report")
        before = html.read_bytes()
        run("report", "--html", str(html), success=False)
        check(html.read_bytes() == before, "Refused overwrite modified report")
        run("report", "--html", str(html), "--overwrite")
        check(fixture["id"] in run("snapshots").stdout, "Snapshot not listed")
        check(json.loads(run("snapshots", "show", fixture["id"]).stdout)["id"] == fixture["id"],
              "Wrong snapshot export")
        run("snapshots", "delete", fixture["id"])
        check(not run("snapshots").stdout.strip(), "Snapshot deletion failed")
        run("report", success=False)
        print(f"Offline packaged-binary smoke passed: {archive.name}")
        if output_directory:
            print(f"Synthetic printable report: {html}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--output-directory", type=Path)
    args = parser.parse_args()
    smoke(args.archive, args.output_directory)


if __name__ == "__main__":
    main()
