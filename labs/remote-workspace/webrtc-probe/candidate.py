"""Internal RW04 media self-check. No registration with the installed Linko app."""
import hashlib
import os
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess

root = Path(os.environ["GITHUB_WORKSPACE"])
tmp = Path(os.environ["RUNNER_TEMP"])
src = tmp / "rw04-source/workspace/src"
out = src / "out/linko-rw04"
win = os.name == "nt"
version = os.environ["LINKO_VERSION"]
suffix = ".exe" if win else ""
stage = tmp / "media-stage"
app = stage / "Linko Media Candidate.app"
payload = stage if win else app / "Contents/MacOS"
payload.mkdir(parents=True)
dest = tmp / "media-installers"
dest.mkdir()
worker = "linko-media-worker" + suffix
entry = "linko-media-check" + suffix
native = "windows_h264_peer.exe" if win else "macos_loopback"
shutil.copy2(out / ("linko_rw04_" + native), payload / worker)


def run(*args, **kwargs):
    subprocess.run(args, check=True, timeout=180, **kwargs)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


env = os.environ.copy()
if win:
    dll = "linko_wgc.dll"
    shutil.copy2(out / dll, payload / dll)
    env["LINKO_WGC_SHA256"] = digest(payload / dll)
else:
    run("codesign", "--force", "--sign", "-", payload / worker)
env["LINKO_MEDIA_SHA256"] = digest(payload / worker)
run("cargo", "build", "--locked", "-p", "peerglide-transport",
    "--example", "paired_media", cwd=root, env=env)
shutil.copy2(root / "target/debug/examples" / ("paired_media" + suffix), payload / entry)
resources = payload if win else app / "Contents/Resources"
resources.mkdir(exist_ok=True)
shutil.copy2(root / "LICENSE", resources / "LICENSE-Linko")
with (resources / "NOTICE.txt").open("wb") as notes:
    notes.write(f"Internal loopback only. Linko {version} {platform.machine()}\n".encode())
    notes.write((tmp / "rw04-report/revisions.txt").read_bytes())
    for path in [src / "LICENSE", src / "PATENTS", *sorted((src / "third_party").rglob("LICENSE*"))]:
        if path.is_file() and not path.is_symlink() and path.resolve().is_relative_to(src):
            notes.write(f"\n{path.relative_to(src)}\n".encode())
            notes.write(path.read_bytes())


def verify(folder):
    for name in [worker, entry] + (["linko_wgc.dll"] if win else []):
        if digest(folder / name) != digest(payload / name):
            raise RuntimeError("installed media changed")
    run(folder / entry, "--self-check", cwd=tmp)
    bad = subprocess.run([folder / entry, str(folder / worker)], cwd=tmp, timeout=15)
    if bad.returncode == 0:
        raise RuntimeError("external executable argument accepted")


if win:
    compiler = shutil.which("ISCC.exe") or Path(os.environ["ProgramFiles(x86)"]) / "Inno Setup 6/ISCC.exe"
    setup = dest / f"Linko-Media-{version}-x64.exe"
    script = tmp / "media.iss"
    script.write_text(rf"""[Setup]
AppId=Linko.RW04.MediaCandidate
AppName=Linko Media Candidate
AppVersion={version}
DefaultDirName={{localappdata}}\Programs\LinkoMediaCandidate
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Uninstallable=yes
UsePreviousAppDir=no
[Files]
Source: "{payload}\*"; DestDir: "{{app}}"; Flags: ignoreversion
""", encoding="utf-8-sig")
    run(compiler, "/O" + str(dest), "/F" + setup.stem, script)
    installed = tmp / "media-installed"
    run(setup, "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/DIR=" + str(installed))
    try:
        verify(installed)
        (installed / worker).write_bytes(b"invalid")
        failure = subprocess.run([installed / entry, "--self-check"], capture_output=True, timeout=15)
        if not failure.returncode or b"media digest mismatch" not in failure.stderr:
            raise RuntimeError("corrupted worker was not rejected before launch")
    finally:
        run(installed / "unins000.exe", "/VERYSILENT", "/NORESTART")
else:
    info = dict(CFBundleExecutable=entry, CFBundleIdentifier="app.linko.media-candidate",
                CFBundleName="Linko Media Candidate", CFBundlePackageType="APPL",
                CFBundleVersion=os.environ["GITHUB_RUN_NUMBER"], CFBundleShortVersionString=version,
                LSMinimumSystemVersion="14.0")
    (app / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
    run("codesign", "--force", "--sign", "-", app)
    dmg = dest / f"Linko-Media-{version}-{platform.machine()}.dmg"
    run("hdiutil", "create", "-srcfolder", stage, "-format", "UDZO", dmg)
    mount = tmp / "media-mounted"
    run("hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg)
    try:
        run("codesign", "--verify", "--deep", "--strict", mount / app.name)
        verify(mount / app.name / "Contents/MacOS")
    finally:
        run("hdiutil", "detach", mount)
(dest / "SHA256SUMS").write_text("".join(
    f"{digest(path)}  {path.name}\n" for path in sorted(dest.iterdir())), encoding="ascii")
