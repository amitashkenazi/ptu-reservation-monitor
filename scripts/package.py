#!/usr/bin/env python3
"""Package a native, version-matched customer binary without customer data."""

import argparse
import hashlib
import os
from pathlib import Path
import platform
import subprocess
import tarfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
TARGETS = {
    "aarch64-apple-darwin": ("Darwin", "arm64"),
    "x86_64-apple-darwin": ("Darwin", "x86_64"),
    "x86_64-pc-windows-msvc": ("Windows", "amd64"),
}
DOCUMENTS = [
    "README.md", "LICENSE", "SECURITY.md", "docs/customer-access.md",
    "docs/pricing.md", "docs/releasing.md",
    "permissions/ptu-inventory-reader.json",
    "permissions/ptu-subscription-reader.json",
]


def version_for_tag(tag=None):
    with (ROOT / "Cargo.toml").open("rb") as source:
        version = tomllib.load(source)["workspace"]["package"]["version"]
    if tag is not None and tag != f"v{version}":
        raise ValueError(f"Release tag {tag!r} must match Cargo version v{version}")
    return version


def package(binary, target, destination, tag=None):
    version = version_for_tag(tag)
    expected_os, expected_arch = TARGETS[target]
    if (platform.system(), platform.machine().lower()) != (expected_os, expected_arch):
        raise ValueError(f"{target} must be built and smoke-tested on its native runner")
    binary = binary.resolve(strict=True)
    result = subprocess.run(
        [str(binary), "--version"], check=True, capture_output=True, text=True,
    )
    if result.stdout.strip() != f"ptu {version}":
        raise ValueError("Binary version does not match Cargo.toml")
    destination.mkdir(parents=True, exist_ok=True)
    name = f"ptu-reservation-monitor-{version}-{target}"
    executable = "ptu.exe" if expected_os == "Windows" else "ptu"
    files = [(binary, executable)] + [(ROOT / path, path) for path in DOCUMENTS]
    extension = ".zip" if expected_os == "Windows" else ".tar.gz"
    archive = destination / (name + extension)
    checksum = archive.with_name(archive.name + ".sha256")
    if archive.exists() or checksum.exists():
        raise FileExistsError(f"Refusing to overwrite release artifacts for {name}")
    if extension == ".zip":
        with zipfile.ZipFile(archive, "x", compression=zipfile.ZIP_DEFLATED) as output:
            for path, relative in files:
                output.write(path, f"{name}/{relative}")
    else:
        with tarfile.open(archive, "x:gz") as output:
            for path, relative in files:
                output.add(path, arcname=f"{name}/{relative}", recursive=False)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    checksum.write_text(f"{digest}  {archive.name}\n", encoding="utf-8")
    return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", choices=TARGETS, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, default=ROOT / "dist")
    parser.add_argument("--tag")
    args = parser.parse_args()
    tag = args.tag
    if tag is None and os.environ.get("GITHUB_REF_TYPE") == "tag":
        tag = os.environ["GITHUB_REF_NAME"]
    print(package(args.binary, args.target, args.output, tag))


if __name__ == "__main__":
    main()
