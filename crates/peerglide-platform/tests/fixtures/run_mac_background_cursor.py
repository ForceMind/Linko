"""Build and verify the test-only Mac cursor process in a hosted desktop."""

import os
from pathlib import Path
import subprocess
import tempfile


def observe(binary):
    result = subprocess.run(
        [binary, "observe"], capture_output=True, text=True, check=True, timeout=6
    )
    pid, visibility = map(int, result.stdout.split())
    return pid, visibility


def main():
    if (
        os.environ.get("GITHUB_ACTIONS"),
        os.environ.get("RUNNER_ENVIRONMENT"),
        os.environ.get("RUNNER_OS"),
    ) != ("true", "github-hosted", "macOS"):
        raise SystemExit("Mac cursor probe runs only on a hosted macOS Actions desktop")

    source = Path(__file__).with_name("mac_background_cursor.mm")
    with tempfile.TemporaryDirectory(prefix="linko-cursor-probe-") as directory:
        binary = Path(directory) / "cursor-probe"
        subprocess.run(
            [
                "xcrun", "--sdk", "macosx", "clang++", "-std=c++17",
                "-fobjc-arc", "-Wall", "-Wextra", "-Werror",
                "-framework", "AppKit", "-framework", "ApplicationServices",
                str(source), str(source.parents[2] / "src/macos_background_cursor.mm"),
                "-o", str(binary),
            ],
            check=True,
            timeout=60,
        )

        initial_pid, initially_visible = observe(binary)
        if initial_pid <= 0 or initially_visible != 1:
            raise RuntimeError(
                "native baseline unavailable: "
                f"external_front_app={initial_pid > 0} visible={initially_visible}"
            )
        # Even on native failure or timeout, observe the desktop from a new process.
        try:
            result = subprocess.run([binary, str(initial_pid)], timeout=12, check=False)
        finally:
            final_pid, visible = observe(binary)
            print(
                f"post_exit visible={visible} "
                f"same_front_app={int(final_pid == initial_pid)}",
                flush=True,
            )
        if result.returncode != 0:
            raise RuntimeError(f"native cursor owner exited with {result.returncode}")
        if (final_pid, visible) != (initial_pid, 1):
            raise RuntimeError("cursor visibility or frontend focus changed after exit")


if __name__ == "__main__":
    main()
