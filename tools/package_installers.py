#!/usr/bin/env python3
"""Wrap a verified portable package and rehearse installation on Actions."""
import argparse
from datetime import datetime
import hashlib
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile

import package
import portable_update
import verify_macos_package
from verify_packaged_update import find_baseline, packaged_archive, start_worker
from verify_portable_package import require


def digest(path):
    with path.open("rb") as data:
        return hashlib.file_digest(data, "sha256").hexdigest()


def verify_copy(source, copy):
    for original in source.rglob("*"):
        if original.is_file() and not original.is_symlink():
            shipped = copy / original.relative_to(source)
            require(shipped.is_file() and not shipped.is_symlink(), f"missing {original.name}")
            require(digest(shipped) == digest(original), f"changed {original.name}")


def build_windows(payload, output, version):
    compiler = shutil.which("ISCC.exe")
    if compiler is None:
        compiler = Path(os.environ["ProgramFiles(x86)"]) / "Inno Setup 6" / "ISCC.exe"
    require(Path(compiler).is_file(), "Inno Setup is required on the hosted runner")
    subprocess.run(
        [
            str(compiler), f"/DApplicationId={package.APP_IDENTIFIER}", f"/DBuildVersion={version}",
            f"/DNumericVersion={version.replace('-', '.')}", f"/DPayloadRoot={payload}",
            f"/O{output.parent}", f"/F{output.stem}",
            str(package.ROOT / "tools" / "linko-windows.iss"),
        ],
        check=True, timeout=180,
    )
    require(output.is_file(), "Windows setup executable not produced")


def windows_installation():
    import winreg

    key = (
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall"
        f"\\{package.APP_IDENTIFIER}_is1"
    )
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key, 0, winreg.KEY_READ) as entry:
            version = winreg.QueryValueEx(entry, "DisplayVersion")[0]
            location = winreg.QueryValueEx(entry, "InstallLocation")[0]
            return version, Path(location).resolve()
    except FileNotFoundError:
        return None


def windows_rehearsal(root, previous, current):
    local = Path(os.environ["LOCALAPPDATA"]).resolve(strict=True)
    installed = (local / "Programs" / "Linko").resolve()
    profile = (local / "PeerGlide").resolve()
    require(
        installed == local / "Programs" / "Linko" and profile == local / "PeerGlide"
        and not installed.exists() and not profile.exists() and windows_installation() is None,
        "installer rehearsal needs a clean hosted account",
    )
    profile.mkdir()
    (profile / "identity").mkdir()
    sentinels = {
        profile / "settings.json": b'{"fixture":"installation smoke"}',
        profile / "trusted-peer.crt.der": b"fixture peer pin",
        profile / "identity" / "cert.der": b"fixture identity",
    }
    for path, value in sentinels.items():
        path.write_bytes(value)

    flags = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]
    environment = {key: value for key, value in os.environ.items()
                   if key.upper() not in ("GH_TOKEN", "GITHUB_TOKEN")}
    try:
        for installer, payload, version in (previous, current):
            subprocess.run([str(installer), *flags, "/SP-"], check=True, env=environment, timeout=120)
            require(windows_installation() == (version, installed), "wrong version or install location")
            verify_copy(payload, installed)
            require(all(path.read_bytes() == value for path, value in sentinels.items()),
                    "installation modified existing settings or identity")
            start_worker(root, installed / "peerglide.exe")
            print(f"PASS: installed {version} with intact payload and user profile")
        uninstallers = list(installed.glob("unins*.exe"))
        require(len(uninstallers) == 1, "upgrade should retain one uninstall entry")
        user_file = installed / "user-added.txt"
        user_file.write_bytes(b"fixture user file")
        subprocess.run([str(uninstallers[0]), *flags], check=True, env=environment, timeout=120)
        require(windows_installation() is None, "uninstall retained the registry entry")
        require(
            all(not (installed / original.relative_to(current[1])).exists()
                for original in current[1].rglob("*") if original.is_file()),
            "uninstall retained installed payload files",
        )
        require(user_file.read_bytes() == b"fixture user file", "uninstall removed user-added file")
        require(all(path.read_bytes() == value for path, value in sentinels.items()),
                "uninstall modified existing settings or identity")
        print("PASS: uninstall removed managed files and kept user settings, identity and extra file")
    finally:
        shutil.rmtree(profile)


def macos_image(root, payload, output, team_id=None):
    applications = payload / "Applications"
    applications.symlink_to("/Applications", target_is_directory=True)
    subprocess.run(
        ["hdiutil", "create", "-format", "UDZO", "-fs", "HFS+", "-volname", "Linko",
         "-srcfolder", str(payload), str(output)],
        check=True, timeout=120,
    )
    subprocess.run(["hdiutil", "verify", str(output)], check=True, timeout=90)
    mount = root / "mounted"
    mount.mkdir()
    subprocess.run(
        ["hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", str(mount), str(output)],
        check=True, timeout=90,
    )
    try:
        verify_copy(payload, mount)
        require((mount / "Applications").readlink() == Path("/Applications"),
                "DMG is missing its Applications shortcut")
        verify_macos_package.verify(mount / package.APP_BUNDLE_NAME, team_id)
        copied = root / "Applications" / package.APP_BUNDLE_NAME
        copied.parent.mkdir()
        subprocess.run(["ditto", str(mount / package.APP_BUNDLE_NAME), str(copied)],
                       check=True, timeout=60)
        verify_copy(payload / package.APP_BUNDLE_NAME, copied)
        verify_macos_package.verify(copied, team_id)
        start_worker(root, copied / "Contents" / "MacOS" / "peerglide")
    finally:
        subprocess.run(["hdiutil", "detach", str(mount)], check=True, timeout=60)
    print("PASS: mounted read-only, verified app and notices, and preserved the seal after copy")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mac-team-id")
    args = parser.parse_args()
    require(os.environ.get("GITHUB_ACTIONS") == "true"
            and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted",
            "installer rehearsal is limited to GitHub-hosted Actions")
    version = package.resolve_version(package.ROOT)
    system, machine = platform.system(), platform.machine()
    if args.mac_team_id is not None:
        require(system == "Darwin", "Developer ID verification requires macOS")
        package.validate_team_id(args.mac_team_id)
    require((system, machine.lower()) in (("Windows", "amd64"), ("Darwin", "arm64")),
            "installer packages require Windows x64 or macOS Apple silicon")
    source = package.build_source(package.ROOT, version, system, machine)
    archive, archive_digest = packaged_archive(Path(os.environ["LINKO_CURRENT_PACKAGE_DIR"]))
    dist = Path(os.environ["LINKO_INSTALLER_DIR"])
    suffix = "-setup.exe" if system == "Windows" else ".dmg"
    output = dist / (archive.stem + suffix)
    checksum = output.with_name(output.name + ".sha256")
    require(not dist.exists(), "installer output directory already exists")

    with tempfile.TemporaryDirectory(prefix="linko-installer-", dir=os.environ["RUNNER_TEMP"]) as folder:
        root = Path(folder)
        versions = root / "versions"
        versions.mkdir()
        payload = portable_update.stage(versions, archive, archive_digest, source,
                                        mac_team_id=args.mac_team_id) / portable_update.PAYLOAD
        dist.mkdir()
        if system == "Windows":
            baseline = find_baseline(root, source)
            require(baseline is not None, "no earlier verified Windows package for upgrade rehearsal")
            old_archive, old_digest, old_source = baseline
            old_version = old_source["build_version"]
            stamp = "%Y.%m.%d-%H%M"
            require(datetime.strptime(old_version, stamp) < datetime.strptime(version, stamp),
                    "Windows upgrade rehearsal needs an earlier version")
            older = portable_update.stage(versions, old_archive, old_digest, old_source) / portable_update.PAYLOAD
            old_setup = root / (old_archive.stem + "-setup.exe")
            build_windows(older, old_setup, old_version)
            build_windows(payload, output, version)
            windows_rehearsal(root, (old_setup, older, old_version), (output, payload, version))
        else:
            macos_image(root, payload, output, args.mac_team_id)
    with checksum.open("x", encoding="ascii") as sidecar:
        sidecar.write(f"{digest(output)}  {output.name}\n")
    print(f"PASS: {output.name} and {checksum.name}")


if __name__ == "__main__":
    main()
