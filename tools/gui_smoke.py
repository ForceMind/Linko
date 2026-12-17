#!/usr/bin/env python3
"""Run under xvfb-run on the Linux CI runner; never touches a user desktop."""
import os
import json
import math
import pathlib
import subprocess
import tempfile
import sys
import time

from gui_worker_resource_smoke import (
    capture_owned_window, capture_workspace, owned_x11_window, require_isolated_x11,
)

# Keep both successful and failed isolated-render evidence for Chinese text/layout.

def run_external(arguments, **options):
    options.setdefault("timeout", 10)
    return subprocess.run(arguments, **options)

def wait_for_display():
    """Probe the existing isolated X server without opening an application."""
    require_isolated_x11()
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        try:
            probe = run_external(
                ["xdotool", "getdisplaygeometry"], capture_output=True, timeout=1
            )
            dimensions = probe.stdout.split()
            if (probe.returncode == 0 and len(dimensions) == 2
                    and all(value.isdigit() and int(value) > 0 for value in dimensions)):
                return
        except subprocess.TimeoutExpired:
            pass
        time.sleep(0.1)
    raise RuntimeError("isolated X11 display did not respond to geometry queries")


def main():
    wait_for_display()
    root = pathlib.Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory(prefix="peerglide-gui-ci-") as temporary:
        profile = pathlib.Path(temporary) / "explicit-profile"
        fallback = pathlib.Path(temporary) / "default-data"
        env = os.environ.copy()
        env.update(XDG_DATA_HOME=str(fallback), LIBGL_ALWAYS_SOFTWARE="1", WINIT_X11_SCALE_FACTOR="1")
        def capture(arguments, name):
            log = pathlib.Path(temporary) / f"{name}.log"
            with log.open("w") as output:
                geometry = pathlib.Path(temporary) / f"{name}-widget-geometry.json"
                if name in {"home", "gesture-lab"}:
                    arguments = [*arguments, "--ui-layout-report", str(geometry)]
                gui = subprocess.Popen([str(root / "target/release/peerglide-gui"), "--data-dir", str(profile), *arguments], env=env, stdout=output, stderr=subprocess.STDOUT)
                window = None
                try:
                    for _ in range(100):
                        if gui.poll() is not None:
                            raise RuntimeError(log.read_text())
                        try:
                            window = owned_x11_window(gui)
                            break
                        except subprocess.CalledProcessError as error:
                            if error.returncode != 1:
                                raise
                        time.sleep(0.1)
                    else:
                        raise TimeoutError("GUI window did not appear")
                    assert (profile / "gui-instance.lock").is_file(), "explicit data directory must own the GUI configuration"
                    assert not (fallback / "peerglide").exists(), "explicit directory must not touch the default profile"
                    time.sleep(1)
                    run_external(["xdotool", "windowfocus", "--sync", window], check=True)
                    if name == "gesture-lab":
                        # Allow both the canvas and Save to be fully visible while drawing.
                        run_external(["xdotool", "windowsize", "--sync", window, "1280", "880"], check=True)
                        time.sleep(0.4)
                    if name in {"home", "gesture-lab"}:
                        for _ in range(30):
                            if geometry.exists():
                                layout = json.loads(geometry.read_text())
                                break
                            time.sleep(0.1)
                        else:
                            raise TimeoutError("real widget geometry was not reported")
                        assert layout["scope"] == "isolated_gui_widget_geometry"
                    if name == "gesture-lab":
                        # Fixed-size, scale-1 virtual window. This is synthetic GUI
                        # input on our isolated X server, never a user desktop.
                        assert layout["version"] == 1
                        cx, cy, cw, ch = layout["canvas"]
                        sx, sy, sw, sh = layout["save"]
                        start_x, start_y = int(cx + 45), int(cy + ch / 2)
                        run_external(["xdotool", "mousemove", "--window", window, str(start_x), str(start_y)], check=True)
                        run_external(["xdotool", "mousedown", "3"], check=True)
                        for delta in (20, 45, 70, 100, 120):
                            run_external(["xdotool", "mousemove", "--window", window, str(start_x + delta), str(start_y)], check=True)
                            time.sleep(0.06)
                        run_external(["xdotool", "mouseup", "3"], check=True)
                        time.sleep(0.3)
                        folder = profile / "gesture-samples"
                        assert not folder.exists(), "recording must not autosave"
                        run_external(["xdotool", "mousemove", "--window", window, str(int(sx + sw / 2)), str(int(sy + sh / 2)), "click", "1"], check=True)
                        sample = None
                        for _ in range(30):
                            files = list(folder.glob("*.json"))
                            if len(files) == 1:
                                # Wait for asynchronous GUI I/O completion, not just
                                # directory entry creation. Persistent bad JSON fails.
                                try:
                                    sample = json.loads(files[0].read_text())
                                    break
                                except (FileNotFoundError, json.JSONDecodeError):
                                    pass
                            time.sleep(0.1)
                        assert len(files) == 1, "Save must create one labelled sample"
                        assert sample is not None, "Save did not complete a valid JSON sample"
                        assert sample["source"] == "egui_canvas" and sample["schema_version"] == 1
                        assert sample["expected_id"] is None, "default label must not follow recognition"
                        points = sample["samples"]
                        assert 2 <= len(points) <= 2048
                        assert points[-1]["x"] - points[0]["x"] > 60
                        evaluation = run_external([
                            "cargo", "run", "--quiet", "--locked", "-p", "peerglide-gestures",
                            "--example", "evaluate", "--", str(folder)
                        ], cwd=root, capture_output=True, text=True, timeout=60, check=True)
                        report = json.loads(evaluation.stdout)
                        assert report["samples"] == 1 and report["negative"] == 1
                        assert report["false_matches"] == 1 and not report["human_acceptance"]
                        print("PASS: synthetic canvas drawing stayed in memory, then explicit Save exported one labelled sample")
                        print("PASS: offline evaluator preserves the independent negative label and reports its false match")
                        sketch_x = int(cx + cw * 0.27)
                        sketch_y = int(cy + ch * 0.80)
                        run_external(["xdotool", "mousemove", "--window", window,
                                      str(sketch_x), str(sketch_y), "mousedown", "3"], check=True)
                        for dx, dy in ((0, -35), (0, -80), (0, -120), (35, -120), (80, -120), (120, -120)):
                            run_external(["xdotool", "mousemove", "--window", window,
                                          str(sketch_x + dx), str(sketch_y + dy)], check=True)
                            time.sleep(0.06)
                        run_external(["xdotool", "mouseup", "3"], check=True)
                        capture_workspace(gui, root / "dist" / "peerglide-gesture-stroke.png")
                        assert len(list(folder.glob("*.json"))) == 1, "new gesture must not autosave"
                        time.sleep(0.2)
                    dest = root / "dist"
                    dest.mkdir(exist_ok=True)
                    # Revalidate PID ownership and capture only original app-window pixels.
                    path = dest / f"peerglide-{name}.png"
                    if name == "gesture-lab":
                        run_external(["xdotool", "windowsize", "--sync", window, "1280", "800"], check=True)
                        time.sleep(0.4)
                        run_external(["xdotool", "mousemove", "--window", window, "1100", "430",
                                      "click", "--repeat", "6", "5"], check=True)
                    capture_workspace(gui, path)
                    if name == "home":
                        time.sleep(0.4)
                        # Scale-1 fresh unpaired workspace, owned Xvfb window only.
                        # Read these screenshots before claiming page/modal proof.
                        assert layout["version"] == 2
                        def click_control(key):
                            rect = layout["controls"][key]
                            assert (len(rect) == 4 and all(type(n) in {int, float} and math.isfinite(n) for n in rect)
                                    and rect[0] >= 0 and rect[1] >= 0 and rect[2] > 0 and rect[3] > 0), key
                            x, y, width, height = rect
                            run_external(["xdotool", "mousemove", "--window", window,
                                          str(round(x + width / 2)), str(round(y + height / 2)), "click", "1"], check=True)
                        click_control("local_screen")
                        run_external(["xdotool", "mousemove", "--window", window, "2", "54"], check=True)
                        capture_workspace(gui, dest / "peerglide-workspace-permissions.png")
                        time.sleep(0.4)
                        assert not (profile / "identity").exists(), "viewing permissions must not enroll"
                        click_control("local_screen")
                        time.sleep(0.3)
                        click_control("workspace_details")
                        capture_workspace(gui, dest / "peerglide-workspace-details.png")
                        assert not (profile / "identity").exists(), "viewing details must not create identity"
                        click_control("workspace_details")
                        click_control("nav_sharing")
                        time.sleep(0.4)
                        capture_workspace(gui, dest / "peerglide-sharing-overview.png")
                        click_control("nav_gestures")
                        time.sleep(0.4)
                        capture_workspace(gui, dest / "peerglide-gesture-practice.png")
                        click_control("nav_settings")
                        # Keep the pointer away from the appearance control in both captures.
                        run_external(["xdotool", "mousemove", "--window", window, "2", "54"], check=True)
                        capture_workspace(gui, dest / "peerglide-settings.png")
                        time.sleep(0.4)
                        click_control("nav_layout")
                        time.sleep(0.3)
                        click_control("add_device")
                        time.sleep(0.4)
                        assert not (profile / "identity").exists(), "opening add must not create identity or click through"
                        capture_workspace(gui, dest / "peerglide-add-device.png")
                    run_external(["xdotool", "windowclose", window], check=True)
                    try:
                        gui.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        gui.terminate()
                        gui.wait(timeout=3)
                    print(f"PASS: {name} native GUI launched and rendered under isolated Xvfb")
                finally:
                    primary_failure = sys.exc_info()[0] is not None
                    cleanup_error = None
                    try:
                        if gui.poll() is None:
                            dest = root / "dist"
                            dest.mkdir(exist_ok=True)
                            try:
                                capture_owned_window(gui, dest / f"peerglide-{name}-final.png", window)
                            except (subprocess.SubprocessError, OSError, ValueError) as error:
                                cleanup_error = error
                        try:
                            run_external(["xdotool", "mouseup", "3"], stdout=subprocess.DEVNULL,
                                         stderr=subprocess.DEVNULL, check=True)
                        except (subprocess.SubprocessError, OSError) as error:
                            cleanup_error = error
                    finally:
                        if gui.poll() is None:
                            gui.kill()
                            gui.wait(timeout=5)
                    if cleanup_error is not None and not primary_failure:
                        raise RuntimeError("isolated GUI cleanup did not finish") from cleanup_error
        capture([], "home")
        capture(["--gesture-lab"], "gesture-lab")
        # Both peers use the exact release CLI and disposable loopback identities.
        # Only the empty eight-cell input and the post-authentication views are captured.
        capture_env = {
            **env,
            "PEERGLIDE_PAIRING_TEST_WORKER": str(root / "target/release/peerglide"),
            "LINKO_UI_CAPTURE_DIR": str(root / "dist"),
        }
        for name in (
            "pairing_panel::tests::captures::capture_real_pairing_views",
            "file_panel::tests::captures::capture_file_settings_and_recovery_review",
        ):
            result = run_external([
                "cargo", "test", "-p", "peerglide-gui", "--locked", name,
                "--", "--exact", "--ignored",
            ], cwd=root, env=capture_env, timeout=90, capture_output=True, text=True)
            print(result.stdout, end="")
            print(result.stderr, end="", file=sys.stderr)
            if result.returncode or "1 passed; 0 failed; 0 ignored" not in result.stdout:
                raise RuntimeError(f"native capture did not run exactly once: {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
