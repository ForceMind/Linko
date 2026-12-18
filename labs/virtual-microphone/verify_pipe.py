"""Exercise the exact private host with synthetic PCM only."""
import hashlib
import os
from pathlib import Path
import shutil
import struct
import subprocess

win = os.name == "nt"
suffix = ".exe" if win else ""
folder = Path(os.environ["RUNNER_TEMP"])
if win:
    folder /= "microphone-build"
host = folder / ("linko-mic-host" + suffix)
production = folder / ("linko-mic-output" + suffix)
for binary in (production, host):
    result = subprocess.run([binary, "--probe"], stdin=subprocess.DEVNULL,
                            capture_output=True, timeout=5)
    if result.returncode != 8 or result.stdout or result.stderr:
        raise RuntimeError("unprovisioned or synthetic device exposed as available")
print("Uninstalled and synthetic outputs remain unavailable.")
owner = struct.pack("<Q", 17)
hello = b"PGM1" + owner
seq = struct.pack("<Q", 1)
frame = owner + b"PGA1" + seq + struct.pack("<480h", *([37] * 480))
for data, code, receipt in [
    (hello + frame, 0, b"R" + seq),
    (b"PGM1" + bytes(8), 1, b""),
    (hello + frame + frame, 3, b"R" + seq),
    (hello + bytes(8) + frame[8:], 3, b"R"),
    (hello + frame[:-1], 3, b"R"),
    (hello + owner + b"BAD1", 3, b"R"),
]:
    result = subprocess.run([host], input=data, capture_output=True, timeout=5)
    if result.returncode != code or result.stdout != receipt or result.stderr:
        raise RuntimeError("invalid receipt, retirement or silence")
print("EOF, retired generation, replay, format and partial frame passed.")
env = os.environ.copy()
env["LINKO_MIC_HOST_SHA256"] = hashlib.sha256(host.read_bytes()).hexdigest()
subprocess.run(["cargo", "build", "--locked", "-p", "peerglide-desktop",
                "--example", "microphone_pipe"], env=env, check=True)
binary = Path("target/debug/examples") / ("microphone_pipe" + suffix)
shutil.copy2(binary, folder / binary.name)
subprocess.run([folder / binary.name], check=True, timeout=20)
