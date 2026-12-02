#!/usr/bin/env python3
"""Verify exactly the expected native archives before writing SHA256SUMS."""

import argparse
import hashlib
import importlib.util
from pathlib import Path

spec = importlib.util.spec_from_file_location("package", Path(__file__).with_name("package.py"))
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)


def manifest(directory, tag):
    version = package.version_for_tag(tag)
    expected = {
        f"ptu-reservation-monitor-{version}-{target}"
        + (".zip" if target.endswith("windows-msvc") else ".tar.gz")
        for target in package.TARGETS
    }
    found = {path.name for path in directory.iterdir()}
    if found != expected | {name + ".sha256" for name in expected}:
        raise ValueError(f"Unexpected or missing release artifacts: {sorted(found)}")
    lines = []
    for name in sorted(expected):
        digest = hashlib.sha256((directory / name).read_bytes()).hexdigest()
        line = f"{digest}  {name}\n"
        if (directory / (name + ".sha256")).read_text(encoding="utf-8") != line:
            raise ValueError(f"Checksum mismatch: {name}")
        lines.append(line)
    (directory / "SHA256SUMS").write_text("".join(lines), encoding="utf-8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--tag", required=True)
    args = parser.parse_args()
    manifest(args.directory, args.tag)
