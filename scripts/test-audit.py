#!/usr/bin/env python3
"""Offline regression coverage for the dependency advisory policy."""

from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "audit", Path(__file__).with_name("audit-dependencies.py")
)
audit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audit)


def report(findings=(), warnings=None):
    return {
        "vulnerabilities": {"count": len(findings), "list": list(findings)},
        "warnings": warnings or {},
    }


class AuditPolicyTests(unittest.TestCase):
    def test_clean_report_passes(self):
        self.assertEqual(audit.evaluate(report()), [])

    def test_all_advisories_fail_without_version_exemptions(self):
        for advisory, package, version in [
            ("RUSTSEC-2023-0071", "rsa", "0.9.10"),
            ("RUSTSEC-2026-0387", "crypto-bigint", "0.5.5"),
            ("RUSTSEC-NEW", "another-package", "1.0.0"),
        ]:
            finding = {
                "advisory": {"id": advisory},
                "package": {"name": package, "version": version},
            }
            self.assertEqual(audit.evaluate(report([finding])), [
                f"{advisory}: {package} {version}",
            ])

    def test_warnings_fail(self):
        self.assertTrue(audit.evaluate(report(warnings={"unsound": [{}]})))

    def test_successful_scanner_output_passes(self):
        result = subprocess.CompletedProcess([], 0, stdout=json.dumps(report()), stderr="")
        with patch.object(audit.subprocess, "run", return_value=result), redirect_stdout(io.StringIO()):
            self.assertEqual(audit.main(), 0)

    def test_incomplete_reports_and_inconsistent_counts_cannot_pass(self):
        with self.assertRaises(KeyError):
            audit.evaluate({})
        invalid = report()
        invalid["vulnerabilities"]["count"] = 1
        with self.assertRaises(ValueError):
            audit.evaluate(invalid)

    def test_missing_scanner_invalid_output_and_scanner_errors_fail(self):
        for result in [
            FileNotFoundError("cargo-audit is unavailable"),
            subprocess.CompletedProcess([], 1, stdout="not JSON", stderr=""),
            subprocess.CompletedProcess([], 1, stdout=json.dumps(report()), stderr="scanner failed"),
            subprocess.CompletedProcess([], 2, stdout=json.dumps(report()), stderr="scanner failed"),
        ]:
            with self.subTest(result=result), redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                if isinstance(result, Exception):
                    with patch.object(audit.subprocess, "run", side_effect=result):
                        self.assertEqual(audit.main(), 1)
                else:
                    with patch.object(audit.subprocess, "run", return_value=result):
                        self.assertEqual(audit.main(), 1)


if __name__ == "__main__":
    unittest.main()
