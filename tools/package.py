#!/usr/bin/env python3
"""Build a local portable prototype; never publish, install or change permissions.

macOS staging bundles use ad-hoc integrity signatures by default. Developer ID
signing uses an identity already imported into an explicitly supplied keychain.
"""
import argparse
from dataclasses import dataclass
import hashlib
import json
import os
import pathlib
import platform
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

import build_version

ROOT = pathlib.Path(__file__).resolve().parent.parent
PRODUCT_NAME = "Linko"
APP_BUNDLE_NAME = PRODUCT_NAME + ".app"
APP_DISPLAY_NAME = "Linko · 屏跃"
APP_ICON_FILE = "Linko.icns"
APP_IDENTIFIER = "com.peerglide.PeerGlide"
WORKER_IDENTIFIER = APP_IDENTIFIER + ".worker"
MICROPHONE_PURPOSE = "仅在您开启麦克风共享并连接到已核验的电脑时使用麦克风。"
SOURCE_MANIFEST = "BUILD_SOURCE.json"
_OBJECT_ID = re.compile(r"[0-9a-f]{40}")
MAC_WORKER = pathlib.Path("Contents/MacOS/peerglide")


def validate_team_id(team_id):
    if not re.fullmatch(r"[A-Z0-9]{10}", team_id):
        raise ValueError("expected a 10-character Apple Team ID")


@dataclass(frozen=True)
class DeveloperID:
    fingerprint: str
    team_id: str
    keychain: pathlib.Path

    def __post_init__(self):
        validate_team_id(self.team_id)
        if not re.fullmatch(r"[0-9a-fA-F]{40}", self.fingerprint):
            raise ValueError("expected a Developer ID Application identity fingerprint")
        if not self.keychain.is_absolute() or not self.keychain.is_file():
            raise ValueError("expected an existing keychain at an absolute path")


def bundle_versions(version):
    """Date-time builds give (YYYY.M.D, YYYYMMDD.HMM); other strings keep the legacy form."""
    try:
        return build_version.bundle_versions_from_display(version)
    except ValueError:
        return version.split("-")[0], version.split("-")[0]


def resolve_version(root):
    """LINKO_VERSION wins (validated); else git commit time; else the Cargo.toml fallback."""
    configured = os.environ.get("LINKO_VERSION")
    if configured:
        try:
            return build_version.validate_display_version(configured)
        except ValueError:
            raise ValueError("LINKO_VERSION must look like YYYY.M.D-HHMM") from None
    try:
        return build_version.display_version(build_version.commit_timestamp(root))
    except (OSError, subprocess.CalledProcessError, ValueError):
        pass
    match = re.search(r'(?m)^version = "([^"\n]+)"', (root / "Cargo.toml").read_text())
    if match is None:
        raise ValueError("workspace version is missing")
    return match.group(1)


def build_source(root, version, system, machine):
    """Record the Git objects used by this build, including a PR merge checkout."""
    review = os.environ.get("LINKO_REVIEW_HEAD")
    github = os.environ.get("GITHUB_SHA") if review else None
    if review is not None and not _OBJECT_ID.fullmatch(review):
        raise ValueError("invalid review commit for package")
    manifest = {
        "schema_version": 1,
        "product": PRODUCT_NAME,
        "application_id": APP_IDENTIFIER,
        "build_version": version,
        "system": system.lower(),
        "machine": machine.lower(),
        "checkout_commit": None,
        "checkout_tree": None,
        "review_commit": review,
    }
    try:
        result = subprocess.run(
            ["git", "-C", str(root), "rev-parse", "HEAD"],
            check=True, capture_output=True,
        )
        commit = result.stdout.decode("ascii").strip()
        if not _OBJECT_ID.fullmatch(commit):
            raise ValueError("invalid package checkout commit")
        # Read the commit object, not a history walk. A depth-1 checkout marks
        # HEAD shallow, but the object's tree and parent records still exist.
        result = subprocess.run(
            ["git", "-C", str(root), "cat-file", "commit", commit],
            check=True, capture_output=True,
        )
    except (OSError, subprocess.CalledProcessError):
        if review is not None:
            raise ValueError("review package requires a Git checkout") from None
        return manifest
    headers = result.stdout.split(b"\n\n", 1)[0].splitlines()
    trees = [line[5:].decode("ascii") for line in headers if line.startswith(b"tree ")]
    parents = [line[7:].decode("ascii") for line in headers if line.startswith(b"parent ")]
    if len(trees) != 1 or not all(_OBJECT_ID.fullmatch(item) for item in [*trees, *parents]):
        raise ValueError("invalid package source object")
    tree = trees[0]
    if github is not None and github != commit:
        raise ValueError("runner checkout differs from GitHub source commit")
    if review is not None and review not in [commit, *parents]:
        raise ValueError("review commit does not match the runner checkout")
    manifest["checkout_commit"] = commit
    manifest["checkout_tree"] = tree
    return manifest


def bundle_info(version):
    short_version, build_number = bundle_versions(version)
    return {"CFBundleName": PRODUCT_NAME, "CFBundleDisplayName": APP_DISPLAY_NAME,
            "CFBundleIdentifier": APP_IDENTIFIER, "CFBundleVersion": build_number,
            "CFBundleShortVersionString": short_version, "CFBundlePackageType": "APPL",
            "CFBundleExecutable": "peerglide-gui", "NSHighResolutionCapable": True,
            "CFBundleIconFile": APP_ICON_FILE,
            "LSMinimumSystemVersion": "13.0", "NSBonjourServices": ["_peerglide._udp", "_peerglide-pair._tcp"],
            "NSMicrophoneUsageDescription": MICROPHONE_PURPOSE,
            "NSLocalNetworkUsageDescription": "屏跃使用本地网络连接已核验的电脑，并转发用户明确同意的键鼠输入。发现设备不会自动登记信任或授予控制权限。"}


def _display_signature(path, run):
    result = run(["codesign", "--display", "--verbose=4", str(path)],
                 check=True, capture_output=True, text=True)
    return (result.stdout or "") + "\n" + (result.stderr or "")


def _require_signer(path, metadata, expected, team_id, run):
    identifiers = re.findall(r"(?m)^Identifier=(.+)$", metadata)
    if identifiers != [expected]:
        raise RuntimeError("staging code signature identifier is not the expected identifier")
    if team_id is None:
        if not re.search(r"(?m)^Signature=adhoc$", metadata):
            raise RuntimeError("staging code signature is not ad-hoc")
        return
    validate_team_id(team_id)
    if (re.findall(r"(?m)^TeamIdentifier=(.+)$", metadata) != [team_id]
            or not re.search(r"(?m)^Timestamp=.+$", metadata)
            or not re.search(r"(?m)^CodeDirectory .*flags=0x[0-9a-f]+\(runtime\)", metadata)):
        raise RuntimeError("staging signature lacks the expected Team ID, timestamp or hardened runtime")
    # Check Apple's certificate policy as well as the embedded identity.
    # This tests the signature without substituting a custom designated requirement.
    requirement = (
        f'identifier "{expected}" and anchor apple generic'
        " and certificate 1[field.1.2.840.113635.100.6.2.6] exists"
        " and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
        f' and certificate leaf[subject.OU] = "{team_id}"'
    )
    run(["codesign", "--verify", "--strict", "-R=" + requirement, str(path)], check=True)


def verify_macos_bundle_metadata(app, run, team_id=None):
    """Read actual codesign metadata and the sealed-resource plist on Mac CI.

    Verify the configured signing policy, identifiers and bundle resource seal.
    """
    contents = app / "Contents"
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    if (info.get("CFBundleName") != PRODUCT_NAME
            or info.get("CFBundleDisplayName") != APP_DISPLAY_NAME
            or info.get("CFBundleIdentifier") != APP_IDENTIFIER
            or info.get("CFBundleExecutable") != "peerglide-gui"
            or info.get("CFBundleIconFile") != APP_ICON_FILE
            or info.get("CFBundlePackageType") != "APPL"):
        raise RuntimeError("staging app bundle identity metadata mismatch")
    icon = (contents / "Resources" / APP_ICON_FILE).read_bytes()
    if icon[:4] != b"icns" or len(icon) <= 8 or int.from_bytes(icon[4:8], "big") != len(icon):
        raise RuntimeError("staging app icon is not a complete ICNS resource")
    main = _display_signature(app, run)
    worker = app / MAC_WORKER
    _require_signer(app, main, APP_IDENTIFIER, team_id, run)
    _require_signer(worker, _display_signature(worker, run), WORKER_IDENTIFIER, team_id, run)
    bound = re.search(r"(?m)^Info\.plist entries=([0-9]+)$", main)
    if bound is None or int(bound.group(1)) == 0:
        raise RuntimeError("staging app Info.plist is not bound to the code signature")
    if re.search(r"(?m)^Sealed Resources version=2(?: |$)", main) is None:
        raise RuntimeError("staging app has no version-2 resource seal")
    seal = plistlib.loads((contents / "_CodeSignature" / "CodeResources").read_bytes())
    nested = seal.get("files2", {}).get("MacOS/peerglide")
    if (not isinstance(nested, dict) or not isinstance(nested.get("cdhash"), bytes)
            or len(nested["cdhash"]) not in (20, 32)):
        raise RuntimeError("staging helper is not recorded as sealed nested code")
    icon_seal = seal.get("files2", {}).get("Resources/" + APP_ICON_FILE)
    if not isinstance(icon_seal, dict) or icon_seal.get("hash2") != hashlib.sha256(icon).digest():
        raise RuntimeError("staging app icon is missing from the resource seal or changed")


def sign_macos_bundle(app, run, developer_id=None):
    """Sign only a newly assembled staging app, inside out, using default DRs."""
    if developer_id is None:
        signing = ["--sign", "-", "--timestamp=none"]
    else:
        signing = ["--sign", developer_id.fingerprint, "--keychain", str(developer_id.keychain),
                   "--options", "runtime", "--timestamp"]
    for path, identifier in ((app / MAC_WORKER, WORKER_IDENTIFIER), (app, APP_IDENTIFIER)):
        run(["codesign", "--force", *signing, "--identifier", identifier, str(path)], check=True)
    # --deep is verification only: never recursively force-resign nested code.
    run(["codesign", "--verify", "--deep", "--strict", str(app)], check=True)
    verify_macos_bundle_metadata(app, run, developer_id.team_id if developer_id else None)


def _stage_bundle(root, bundle, system, version, source, run, developer_id):
    bundle.mkdir()
    (bundle / SOURCE_MANIFEST).write_text(
        json.dumps(source, ensure_ascii=True, sort_keys=True, indent=2) + "\n",
        encoding="utf-8",
    )
    binary_dir = bundle
    if system == "Darwin":
        contents = bundle / APP_BUNDLE_NAME / "Contents"
        binary_dir = contents / "MacOS"
        binary_dir.mkdir(parents=True)
        (contents / "Info.plist").write_bytes(plistlib.dumps(bundle_info(version)))
        resources = contents / "Resources"
        resources.mkdir()
        shutil.copy2(root / "apps/peerglide-gui/assets/brand" / APP_ICON_FILE,
                     resources / APP_ICON_FILE)
    suffix = ".exe" if system == "Windows" else ""
    gui_entry = "peerglide-gui" if system == "Darwin" else ("Linko.exe" if system == "Windows" else "linko")
    # Rename only new staging output. The compiled bin and sibling worker names
    # remain compatible with existing builds and current_exe().with_file_name().
    shutil.copy2(root / "target" / "release" / ("peerglide" + suffix), binary_dir)
    shutil.copy2(root / "target" / "release" / ("peerglide-gui" + suffix), binary_dir / gui_entry)
    for name in ("README.md", "LICENSE", "SECURITY.md"):
        shutil.copy2(root / name, bundle)
    shutil.copytree(root / "docs", bundle / "docs")
    run([sys.executable, str(root / "tools" / "third_party.py"), "--notices", str(bundle / "third-party")],
        cwd=root, check=True)
    signing = ("macOS bundle uses local ad-hoc integrity signatures only; no Developer ID publisher identity or notarization.\n"
               if system == "Darwin" else "Windows/Linux archive has no authenticated publisher signature or notarization.\n")
    if developer_id is not None:
        signing = f"macOS bundle is signed by Developer ID Application team {developer_id.team_id}. Notarization pending.\n"
    launch = ("Open Linko.app; keep its GUI and peerglide worker together inside Contents/MacOS.\n"
              if system == "Darwin" else
              "Launch Linko.exe; keep peerglide.exe in the same directory.\n"
              if system == "Windows" else
              "Launch ./linko; keep ./peerglide in the same directory. Linux supports GUI/communication diagnostics, not native input.\n")
    (bundle / "PROTOTYPE.txt").write_text(
        "Linko experimental prototype.\n"
        + launch
        + "Existing configuration, device identities and protocol identifiers are not migrated or replaced by packaging.\n"
        "Physical Windows/macOS dual-machine acceptance remains pending.\n"
        + signing
        + "Windows archive is portable, not an installer.\n"
        "Do not disable OS security protections. Build locally if OS trust policy blocks this prototype.\n"
        "Dependency notices and published source fallbacks are included for review; this is not a completed legal audit.\n",
        encoding="utf-8")
    if system == "Darwin":
        # All app contents exist before signing. Never modify the app after this.
        sign_macos_bundle(bundle / APP_BUNDLE_NAME, run, developer_id)


def build_package(root=ROOT, system=None, machine=None, run=None, *, developer_id=None):
    """Assemble/sign new temporary staging, verify, then create a new archive."""
    root = pathlib.Path(root)
    system = system or platform.system()
    machine = machine or platform.machine()
    run = run or subprocess.run
    if developer_id is not None and system != "Darwin":
        raise ValueError("Developer ID packaging requires macOS")
    version = resolve_version(root)
    source = build_source(root, version, system, machine)
    label = f"{PRODUCT_NAME}-{version}-{system.lower()}-{machine.lower()}"
    dist = root / "dist"
    archive = dist / (label + ".zip")
    checksum = archive.with_suffix(".zip.sha256")
    if any(path.exists() or path.is_symlink() for path in (archive, checksum)):
        raise FileExistsError("package output already exists; refusing to replace an artifact")
    dist.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="peerglide-package-") as temporary:
        bundle = pathlib.Path(temporary) / label
        _stage_bundle(root, bundle, system, version, source, run, developer_id)
        archive_created = False
        checksum_created = False
        try:
            with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED, strict_timestamps=False) as zipped:
                archive_created = True
                for file in sorted(bundle.rglob("*")):
                    if file.is_file():
                        zipped.write(file, file.relative_to(bundle.parent))
            digest = hashlib.sha256()
            with archive.open("rb") as source:
                for chunk in iter(lambda: source.read(1024 * 1024), b""):
                    digest.update(chunk)
            with checksum.open("x", encoding="utf-8") as output:
                checksum_created = True
                output.write(f"{digest.hexdigest()}  {archive.name}\n")
        except BaseException:
            # Only outputs created by this invocation are eligible for cleanup.
            if checksum_created:
                checksum.unlink()
            if archive_created:
                archive.unlink()
            raise
    return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--developer-id", nargs=3, metavar=("FINGERPRINT", "TEAM_ID", "KEYCHAIN"))
    args = parser.parse_args()
    developer_id = None
    if args.developer_id:
        fingerprint, team_id, keychain = args.developer_id
        developer_id = DeveloperID(fingerprint, team_id, pathlib.Path(keychain))
    print(build_package(developer_id=developer_id))
    return 0


if __name__ == "__main__":
    sys.exit(main())
