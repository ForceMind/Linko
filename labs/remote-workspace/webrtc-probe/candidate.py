"""Internal RW04 media self-check. No registration with the installed Linko app."""
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import re
import shutil
import subprocess
import sys
import time
import uuid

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
gui = "peerglide-gui" + suffix
cli = "peerglide" + suffix
picker = "linko-window-picker" + suffix
live = "linko-window-live" + suffix
hd = "linko-window-hd" + suffix
native = "windows_h264_peer.exe" if win else "macos_loopback"
shutil.copy2(out / ("linko_rw04_" + native), payload / worker)


def run(*args, **kwargs):
    subprocess.run(args, check=True, timeout=180, **kwargs)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


env = os.environ.copy()
shutil.copy2(out / ("linko_window_live" + suffix), payload / live)
shutil.copy2(out / ("linko_window_hd" + suffix), payload / hd)
if win:
    shutil.copy2(out / picker, payload / picker)
    dll = "linko_wgc.dll"
    shutil.copy2(out / dll, payload / dll)
    env["LINKO_WGC_SHA256"] = digest(payload / dll)
else:
    run("xcrun", "clang", "-mmacosx-version-min=14.0", "-fobjc-arc", "-fblocks", "-O2",
        Path(__file__).with_name("picker.m"), "-framework", "AppKit", "-framework", "CoreGraphics",
        "-framework", "CoreImage", "-framework", "CoreMedia", "-framework", "CoreVideo",
        "-framework", "QuartzCore", "-framework", "ScreenCaptureKit",
        "-framework", "Accelerate", "-lcompression",
        "-o", payload / picker)
    for name in (worker, live, hd, picker):
        run("codesign", "--force", "--sign", "-", payload / name)
env["LINKO_WINDOW_LIVE_SHA256"] = digest(payload / live)
env["LINKO_WINDOW_HD_SHA256"] = digest(payload / hd)
env["LINKO_WINDOW_PICKER_SHA256"] = digest(payload / picker)
env["LINKO_MEDIA_SHA256"] = digest(payload / worker)
run("cargo", "build", "--locked", "-p", "peerglide-transport",
    "--example", "paired_media", cwd=root, env=env)
shutil.copy2(root / "target/debug/examples" / ("paired_media" + suffix), payload / entry)
env["CARGO_PROFILE_DEV_DEBUG"] = "0"
subprocess.run(["cargo", "build", "--locked", "-p", "peerglide-gui", "-p", "peerglide-desktop"],
               cwd=root, env=env, check=True, timeout=1200)
for name in (gui, cli):
    shutil.copy2(root / "target/debug" / name, payload / name)
if not win:
    for name in (entry, cli):
        run("codesign", "--force", "--sign", "-", payload / name)
resources = payload if win else app / "Contents/Resources"
resources.mkdir(exist_ok=True)
run(sys.executable, root / "tools/third_party.py", "--notices", resources / "third-party", cwd=root)
shutil.copy2(root / "LICENSE", resources / "LICENSE-Linko")
with (resources / "NOTICE.txt").open("wb") as notes:
    notes.write(f"Internal window candidate. Linko {version} {platform.machine()}\n".encode())
    notes.write((tmp / "rw04-report/revisions.txt").read_bytes())
    for path in [src / "LICENSE", src / "PATENTS", *sorted((src / "third_party").rglob("LICENSE*"))]:
        if path.is_file() and not path.is_symlink() and path.resolve().is_relative_to(src):
            notes.write(f"\n{path.relative_to(src)}\n".encode())
            notes.write(path.read_bytes())


def motion_rates(result, source):
    # Never forward arbitrary child stderr, titles, frame data or session descriptions.
    samples = {stage: [] for stage in ("capture", "tx", "rx", "app", "display")}
    log = result.stderr
    if result.returncode:
        print(f"Native motion test exited {result.returncode}", flush=True)
        for line in (log + b"\n" + result.stdout).splitlines():
            for path in re.findall(rb"[a-z_]+\.rs:[0-9]+:[0-9]+", line):
                print("Native test failure at " + path.decode(), flush=True)
            for reason in (b"lost preview", b"window job ended early", b"window panel timeout",
                           b"moving stripe not observed", b"fixture", b"deadline has elapsed"):
                if reason in line:
                    print("Native fixture: " + reason.decode(), flush=True)
    for line in log.rsplit(b"Motion begin", 1)[-1].splitlines():
        if not re.fullmatch(rb"Motion (capture|tx|rx|app|display)( [a-z]+=[0-9]+)+", line):
            continue
        parts = line.decode("ascii").split()
        samples[parts[1]].append({k: int(v) for k, v in (p.split("=") for p in parts[2:])})
    display = samples["display"]
    if display:
        samples["source"] = [
            {"ms": int(ms), "rendered": int(count)}
            for ms, count in re.findall(rb"Motion source ms=(\d+) rendered=(\d+)", source)
            if display[0]["ms"] <= int(ms) <= display[-1]["ms"]
        ]
    for stage, rows in samples.items():
        print(f"Motion {stage} cumulative: {rows}", flush=True)
    result.check_returncode()
    for stage, rows in samples.items():
        if len(rows) < 4:
            raise RuntimeError(f"missing motion samples for {stage}")
        # Drop startup. Use actual deltas, not the nominal timer interval.
        first, last = rows[1], rows[-1]
        seconds = (last["ms"] - first["ms"]) / 1000
        rates = {k: round((last[k] - first[k]) / seconds, 2)
                 for k in first if not k.endswith("ms")}
        if stage == "capture":
            print("Motion capture conversion ms per fresh frame:",
                  round((last["convertms"] - first["convertms"]) / max(1, last["fresh"] - first["fresh"]), 2))
        if stage == "display":
            print("Motion UI poll ms per drawn frame:",
                  round((last["pollms"] - first["pollms"]) / max(1, last["drawn"] - first["drawn"]), 2))
            print("Motion UI paint ms per tick:",
                  round((last["paintms"] - first["paintms"]) / max(1, last["ticks"] - first["ticks"]), 2))
        print(f"Motion {stage} fps over {seconds:.2f}s: {rates}", flush=True)
        if any(rate <= 0 for key, rate in rates.items() if key != "dropped"):
            raise RuntimeError(f"inactive motion stage {stage}")


def native_check(folder):
    fixture = out / ("window-fixture" + suffix)
    if not win:
        run(folder / picker, "--check-visible-rows")
        run(folder / picker, "--preflight")
        run("xcrun", "clang", "-fobjc-arc", "-fblocks", Path(__file__).with_name("fixture.m"),
            "-framework", "AppKit", "-o", fixture)
    # Cargo owns its intermediate directories. Use its reported test binary
    # and an isolated runtime directory for the exact installed companions.
    build = subprocess.run(["cargo", "test", "--locked", "-p", "peerglide-gui",
                            "--bin", "peerglide-gui", "--no-run",
                            "--message-format=json-render-diagnostics"], cwd=root, env=env,
                           stdout=subprocess.PIPE, check=True, timeout=480)
    binaries = [item["executable"] for item in map(json.loads, build.stdout.splitlines())
                if item.get("executable") and item["target"]["name"] == "peerglide-gui"]
    if len(binaries) != 1:
        raise RuntimeError("missing GUI test executable")
    helpers = tmp / "window-check"
    helpers.mkdir()
    test = helpers / ("window-check" + suffix)
    shutil.copy2(binaries[0], test)
    for name in [picker, live, hd] + (["linko_wgc.dll"] if win else []):
        shutil.copy2(folder / name, helpers / name)
    # Check the same App build before the native viewing fixture takes focus.
    gate = "delayed_inspection_cannot_disclose_a_withdrawn_basename"
    result = subprocess.run([test, gate, "--test-threads=1"], cwd=helpers, env=env,
                            stdout=subprocess.PIPE, check=True, timeout=30)
    if (gate + " ... ok").encode() not in result.stdout:
        raise RuntimeError("missing edge disclosure regression")
    print("Withdrawn edge offers did not disclose a name.")
    env["LINKO_OWNED_TEST_WINDOW"] = "Linko-" + uuid.uuid4().hex
    if not win:
        env["LINKO_MOTION_COUNTS"] = "1"
    child = subprocess.Popen([fixture, env["LINKO_OWNED_TEST_WINDOW"]],
                             stdout=None if win else subprocess.PIPE)
    try:
        time.sleep(2)
        result = subprocess.run([test, "native_window_round_trip", "--nocapture", "--test-threads=1"],
                                cwd=helpers, env=env, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, timeout=125)
        if not win:
            child.terminate()
            source, _ = child.communicate(timeout=10)
            motion_rates(result, source)
        result.check_returncode()
        if b"both colors and remote stop passed" not in result.stdout:
            raise RuntimeError("native capture check did not exercise both colors")
        if b"App receiver cleared live texture and source retired" not in result.stdout:
            raise RuntimeError("missing application receiver stop evidence")
        for tx, rx in [(True, True), (False, True), (True, False)]:
            evidence = f"Native profiles tx={str(tx).lower()} rx={str(rx).lower()} passed"
            if evidence.encode() not in result.stdout:
                raise RuntimeError("missing native profile evidence")
            print(evidence)
        for line in result.stdout.splitlines():
            if b"Native HD receive rate " in line:
                print("Native HD receive rate " + line.split(b"Native HD receive rate ")[1].decode())
        print("App receiver cleared live texture and source retired.")
        print("Native selection, paired video, both colors and remote stop passed.")
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=10)


def verify(folder):
    for name in [gui, cli, picker, live, hd, worker, entry] + (["linko_wgc.dll"] if win else []):
        if digest(folder / name) != digest(payload / name):
            raise RuntimeError("installed media changed")
    run(folder / gui, "--version", cwd=tmp)
    run(folder / cli, "--version", cwd=tmp)
    run(folder / entry, "--self-check", cwd=tmp)
    native_check(folder)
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
Source: "{payload}\*"; DestDir: "{{app}}"; Flags: ignoreversion recursesubdirs createallsubdirs
[Icons]
Name: "{{userprograms}}\Linko Media Candidate"; Filename: "{{app}}\peerglide-gui.exe"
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
    # The media build runs the full desktop app, including discovery and audio.
    sys.path.insert(0, str(root / "tools"))
    import package

    info = package.bundle_info(version)
    info.update(CFBundleIdentifier="app.linko.media-candidate",
                CFBundleName=app.stem, CFBundleDisplayName=app.stem,
                LSMinimumSystemVersion="14.0")
    icon = root / "apps/peerglide-gui/assets/brand" / info["CFBundleIconFile"]
    shutil.copy2(icon, resources / icon.name)
    (app / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
    run("codesign", "--force", "--sign", "-", app)
    dmg = dest / f"Linko-Media-{version}-{platform.machine()}.dmg"
    run("hdiutil", "create", "-srcfolder", stage, "-format", "UDZO", dmg)
    mount = tmp / "media-mounted"
    run("hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg)
    try:
        run("codesign", "--verify", "--deep", "--strict", mount / app.name)
        contents = mount / app.name / "Contents"
        mounted = plistlib.loads((contents / "Info.plist").read_bytes())
        if (mounted != info or not mounted.get("NSMicrophoneUsageDescription")
                or not mounted.get("NSLocalNetworkUsageDescription")
                or not mounted.get("NSBonjourServices")
                or digest(contents / "Resources" / icon.name) != digest(icon)):
            raise RuntimeError("media app metadata or icon mismatch")
        verify(contents / "MacOS")
    finally:
        run("hdiutil", "detach", mount)
(dest / "SHA256SUMS").write_text("".join(
    f"{digest(path)}  {path.name}\n" for path in sorted(dest.iterdir())), encoding="ascii")
