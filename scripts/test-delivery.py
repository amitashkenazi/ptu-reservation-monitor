#!/usr/bin/env python3
"""Focused release packaging and customer-documentation regression tests."""

import importlib.util
import hashlib
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("package", Path(__file__).with_name("package.py"))
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)
release_spec = importlib.util.spec_from_file_location(
    "release", Path(__file__).with_name("release-manifest.py"),
)
release = importlib.util.module_from_spec(release_spec)
release_spec.loader.exec_module(release)


class DeliveryTests(unittest.TestCase):
    def test_release_tag_must_match_workspace_version(self):
        version = package.version_for_tag()
        self.assertEqual(package.version_for_tag(f"v{version}"), version)
        with self.assertRaises(ValueError):
            package.version_for_tag("v999.0.0")

    def test_archives_contain_only_binary_and_allowlisted_documents(self):
        for target, (system, arch) in package.TARGETS.items():
            with self.subTest(target=target), tempfile.TemporaryDirectory() as temporary:
                directory = Path(temporary)
                binary = directory / ("ptu.exe" if system == "Windows" else "ptu")
                binary.write_bytes(b"synthetic executable")
                with patch.object(package.platform, "system", return_value=system), \
                     patch.object(package.platform, "machine", return_value=arch), \
                     patch.object(package.subprocess, "run") as run:
                    run.return_value.stdout = f"ptu {package.version_for_tag()}\n"
                    archive = package.package(binary, target, directory / "dist")
                    if system == "Windows":
                        with zipfile.ZipFile(archive) as source:
                            names = source.namelist()
                    else:
                        with tarfile.open(archive) as source:
                            names = source.getnames()
                    expected = set(package.DOCUMENTS) | {binary.name}
                    self.assertEqual({name.split("/", 1)[1] for name in names}, expected)
                    self.assertTrue(archive.with_name(archive.name + ".sha256").is_file())
                    with self.assertRaises(FileExistsError):
                        package.package(binary, target, directory / "dist")
                    run.return_value.stdout = "ptu 999.0.0"
                    with self.assertRaises(ValueError):
                        package.package(binary, target, directory / "other")

    def test_cross_architecture_packaging_is_rejected(self):
        with patch.object(package.platform, "system", return_value="Linux"), \
             patch.object(package.platform, "machine", return_value="x86_64"):
            with self.assertRaises(ValueError):
                package.package(Path("missing"), "aarch64-apple-darwin", Path("unused"))

    def test_release_manifest_rejects_incomplete_or_tampered_assets(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            version = package.version_for_tag()
            tag = f"v{version}"
            with self.assertRaises(ValueError):
                release.manifest(directory, tag)
            for target in package.TARGETS:
                extension = ".zip" if target.endswith("windows-msvc") else ".tar.gz"
                archive = directory / f"ptu-reservation-monitor-{version}-{target}{extension}"
                archive.write_bytes(b"synthetic archive")
                digest = hashlib.sha256(archive.read_bytes()).hexdigest()
                archive.with_name(archive.name + ".sha256").write_text(
                    f"{digest}  {archive.name}\n", encoding="utf-8",
                )
            checksum = next(directory.glob("*.sha256"))
            correct = checksum.read_text(encoding="utf-8")
            checksum.write_text("invalid", encoding="utf-8")
            with self.assertRaises(ValueError):
                release.manifest(directory, tag)
            self.assertFalse((directory / "SHA256SUMS").exists())
            checksum.write_text(correct, encoding="utf-8")
            release.manifest(directory, tag)
            self.assertEqual(len((directory / "SHA256SUMS").read_text().splitlines()), 3)

    def test_documented_pricing_schema_matches_complete_embedded_catalog(self):
        document = (ROOT / "docs/pricing.md").read_text()
        example = json.loads(document.split("```json\n", 1)[1].split("```", 1)[0])
        catalog = json.loads((ROOT / "shared/retail-prices.json").read_text())
        self.assertEqual(example["schemaVersion"], 1)
        self.assertEqual(set(example["rateCards"]), {card["id"] for card in catalog["rateCards"]})


if __name__ == "__main__":
    unittest.main()
