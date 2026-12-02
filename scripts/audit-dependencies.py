#!/usr/bin/env python3
"""Run cargo-audit and fail closed on all advisories, warnings and scanner errors."""

import json
import subprocess
import sys


def evaluate(report):
    """Return policy failures; unknown report shapes fail closed."""
    failures = []
    vulnerabilities = report["vulnerabilities"]
    findings = vulnerabilities["list"]
    if vulnerabilities["count"] != len(findings):
        raise ValueError("Inconsistent cargo-audit vulnerability count")
    for finding in findings:
        advisory = finding["advisory"]["id"]
        package = finding["package"]
        failures.append(f"{advisory}: {package['name']} {package['version']}")
    for kind, warnings in report["warnings"].items():
        if warnings:
            failures.append(f"Unreviewed cargo-audit warnings: {kind}")
    return failures


def main():
    try:
        result = subprocess.run(
            ["cargo-audit", "audit", "--json"],
            capture_output=True, text=True, check=False,
        )
        if result.stderr:
            print(result.stderr, file=sys.stderr, end="")
        report = json.loads(result.stdout)
        failures = evaluate(report)
        if result.returncode not in (0, 1) or (
            result.returncode != 0 and report["vulnerabilities"]["count"] == 0
        ):
            failures.append(f"cargo-audit failed with exit code {result.returncode}")
        report["policyFailures"] = failures
        print(json.dumps(report, indent=2))
        for failure in failures:
            print(f"ERROR: {failure}", file=sys.stderr)
        return 1 if failures else 0
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"Dependency audit could not be completed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
