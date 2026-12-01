#!/usr/bin/env python3
"""Verify sealed prototype bytes after ZIP extraction; never launches the app."""
import argparse
import pathlib
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

from package import APP_BUNDLE_NAME, APP_ICON_FILE, MAC_WORKER, PRODUCT_NAME, verify_macos_bundle_metadata


def verify(app, team_id=None):
    subprocess.run(["codesign", "--verify", "--deep", "--strict", str(app)], check=True)
    verify_macos_bundle_metadata(app, subprocess.run, team_id)


def designated_requirement(path):
    result = subprocess.run(
        ["codesign", "--display", "--requirements", "-", str(path)],
        capture_output=True, text=True, check=True,
    )
    requirements = re.findall(
        r"(?m)^(?:#\s*)?designated => (.+)$", result.stdout + "\n" + result.stderr,
    )
    if len(requirements) != 1:
        raise ValueError("expected exactly one designated requirement")
    return requirements[0]


def verify_upgrade_identity(previous, candidate, team_id):
    if team_id is None:
        raise ValueError("an expected Developer ID Team ID is required for an upgrade identity check")
    for app in (previous, candidate):
        verify(app, team_id)
    versions = {
        plistlib.loads((app / "Contents/Info.plist").read_bytes())["CFBundleVersion"]
        for app in (previous, candidate)
    }
    if len(versions) != 2:
        raise ValueError("upgrade identity checks need two different build versions")
    for relative in (pathlib.Path("."), MAC_WORKER):
        for source, target in ((previous, candidate), (candidate, previous)):
            requirement = designated_requirement(source / relative)
            command = ["codesign", "--verify", "--strict", "-R=" + requirement]
            subprocess.run([*command, str(source / relative)], check=True)
            subprocess.run([*command, str(target / relative)], check=True)
    print("PASS: both app and worker designated requirements match across both versions")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--team-id")
    parser.add_argument("--previous-app", type=pathlib.Path)
    args = parser.parse_args()
    if args.previous_app is not None and args.team_id is None:
        parser.error("--previous-app requires --team-id")
    if sys.platform != "darwin":
        raise RuntimeError("this verification requires macOS codesign")
    archives = list(pathlib.Path("dist").glob(f"{PRODUCT_NAME}-*-darwin-*.zip"))
    if len(archives) != 1:
        raise RuntimeError("expected one new macOS package")
    with zipfile.ZipFile(archives[0]) as zipped:
        for entry in zipped.infolist():
            path = pathlib.PurePosixPath(entry.filename)
            if path.is_absolute() or ".." in path.parts:
                raise RuntimeError("unsafe package path")
    with tempfile.TemporaryDirectory(prefix="peerglide-signature-roundtrip-") as directory:
        root = pathlib.Path(directory)
        extracted = root / "extracted"
        subprocess.run(["ditto", "-x", "-k", str(archives[0].resolve()), str(extracted)], check=True)
        apps = list(extracted.glob(f"*/{APP_BUNDLE_NAME}"))
        if len(apps) != 1:
            raise RuntimeError("expected one app bundle")
        if args.previous_app is None:
            verify(apps[0], args.team_id)
        else:
            verify_upgrade_identity(args.previous_app.resolve(strict=True), apps[0], args.team_id)
        for kind in ("plist", "helper", "icon"):
            altered = root / kind / APP_BUNDLE_NAME
            shutil.copytree(apps[0], altered)
            if kind == "plist":
                path = altered / "Contents/Info.plist"
                value = plistlib.loads(path.read_bytes())
                value["CFBundleDisplayName"] += " modified fixture"
                path.write_bytes(plistlib.dumps(value))
            elif kind == "helper":
                path = altered / "Contents/MacOS/peerglide"
                with path.open("r+b") as file:
                    file.seek(4096)
                    byte = file.read(1)
                    if not byte:
                        raise RuntimeError("helper fixture is too small")
                    file.seek(4096)
                    file.write(bytes([byte[0] ^ 1]))
            else:
                path = altered / "Contents/Resources" / APP_ICON_FILE
                data = bytearray(path.read_bytes())
                data[-1] ^= 1
                path.write_bytes(data)
            result = subprocess.run(["codesign", "--verify", "--deep", "--strict", str(altered)],
                                    capture_output=True)
            if result.returncode == 0:
                raise RuntimeError("modified package was incorrectly accepted")
    print("PASS: extracted macOS bundle identity/icon/seal and modified plist/helper/icon rejection")
    policy = "Developer ID Application" if args.team_id is not None else "ad-hoc"
    print(f"Signature policy verified: {policy}. Notarization and OS permission retention require separate checks.")


if __name__ == "__main__":
    main()
