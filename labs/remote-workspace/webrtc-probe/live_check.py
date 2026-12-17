"""Bounded synthetic two-process check. Never write frames or SDP to disk."""
from pathlib import Path
import os
import struct
import subprocess
import threading
import time

worker = Path(os.environ["RUNNER_TEMP"]) / "rw04-source/workspace/src/out/linko-rw04"
worker /= "linko_window_live.exe" if os.name == "nt" else "linko_window_live"
size = 640 * 480 * 4


def start(role):
    child = subprocess.Popen([worker, "--paired"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    child.stdin.write(struct.pack("<II", role, 0x7f000001))
    child.stdin.flush()
    return child


def relay(a, b):
    header = a.stdout.read(4)
    length, = struct.unpack("<I", header)
    if not 1 <= length <= 32768:
        raise ValueError("invalid description length")
    body = a.stdout.read(length)
    if len(body) != length:
        raise ValueError("short description")
    b.stdin.write(header + body)
    b.stdin.flush()


source = start(0x51575053)
viewer = start(0x51575056)
timer = threading.Timer(35, lambda: (source.kill(), viewer.kill()))
timer.start()
try:
    relay(source, viewer)
    relay(viewer, source)

    def send():
        for value in (48, 192):
            data = bytes((value, value, value, 255)) * (size // 4)
            for _ in range(32):
                source.stdin.write(data)
                source.stdin.flush()
                time.sleep(0.06)
        source.stdin.close()

    thread = threading.Thread(target=send, daemon=True)
    thread.start()
    seen = []
    while True:
        data = viewer.stdout.read(size)
        if not data:
            break
        if len(data) != size:
            raise ValueError("partial output")
        if not seen and abs(data[0] - 48) < 20:
            seen.append(1)
        if seen == [1] and abs(data[0] - 192) < 20:
            seen.append(2)
    thread.join(timeout=3)
    if seen != [1, 2] or source.wait(timeout=5) or viewer.wait(timeout=5):
        raise RuntimeError("video did not change and retire cleanly")
    print("Live window workers: two decoded changes, EOF and viewer retirement passed.")
finally:
    timer.cancel()
    for child in (source, viewer):
        if child.poll() is None:
            child.kill()
        child.wait()
