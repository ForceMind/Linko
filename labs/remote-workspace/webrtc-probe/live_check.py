"""Bounded synthetic two-process check. Never write frames or SDP to disk."""
from pathlib import Path
import os
import struct
import subprocess
import sys
import threading
import time

worker = Path(os.environ["RUNNER_TEMP"]) / "rw04-source/workspace/src/out/linko-rw04"
hd = sys.argv[1:] == ["--hd"]
name = "linko_window_hd" if hd else "linko_window_live"
worker /= name + (".exe" if os.name == "nt" else "")
size = (1920 * 1080 if hd else 640 * 480) * 4


def start(role):
    env = dict(os.environ, LINKO_SYNTHETIC_FRAME_COUNTS="1")
    child = subprocess.Popen([worker, "--paired"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             env=env)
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
    if hd:
        lines = body.splitlines()
        payloads = [line.split(b":", 1)[1].split()[0] for line in lines
                    if line.startswith(b"a=rtpmap:") and line.endswith(b" H264/90000")]
        required = {b"profile-level-id=42e028", b"packetization-mode=1"}
        if not any(required <= set(line.split(b" ", 1)[1].split(b";"))
                   for pt in payloads for line in lines if line.startswith(b"a=fmtp:" + pt + b" ")):
            raise RuntimeError("missing common H264 HD profile")
    b.stdin.write(header + body)
    b.stdin.flush()


def receive(stream):
    if not hd or sys.platform != "darwin":
        return stream.read(size)
    import ctypes
    header = stream.read(4)
    if not header:
        return b""
    length, = struct.unpack("<I", header)
    if not 0 < length <= size:
        raise ValueError("invalid local frame length")
    block = stream.read(length)
    if len(block) != length:
        raise ValueError("incomplete block")
    if length == size:
        return block
    decoded = ctypes.create_string_buffer(size)
    decode = ctypes.CDLL("/usr/lib/libcompression.dylib").compression_decode_buffer
    decode.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_size_t,
                       ctypes.c_void_p, ctypes.c_uint32]
    decode.restype = ctypes.c_size_t
    if decode(decoded, size, block, length, None, 0x100) != size:
        raise ValueError("invalid decoded length")
    return decoded.raw


source = start(0x51575053)
viewer = start(0x51575056)
timer = threading.Timer(35, lambda: (source.kill(), viewer.kill()))
timer.start()
try:
    relay(source, viewer)
    relay(viewer, source)
    submitted = []

    def send():
        for value in (48, 192):
            data = bytes((value, value, value, 255)) * (size // 4)
            start_time = time.monotonic()
            for i in range(60 if hd else 32):
                if hd and sys.platform == "darwin":
                    source.stdin.write(struct.pack("<I", size))
                source.stdin.write(data)
                source.stdin.flush()
                submitted.append(time.monotonic())
                time.sleep(max(0, start_time + (i + 1) / 30 - time.monotonic()) if hd else 0.06)
        source.stdin.close()

    thread = threading.Thread(target=send, daemon=True)
    thread.start()
    seen = []
    arrivals = []
    while True:
        data = receive(viewer.stdout)
        if not data:
            break
        if len(data) != size:
            raise ValueError("partial output")
        arrivals.append(time.monotonic())
        if not seen and abs(data[0] - 48) < 20:
            seen.append(1)
        if seen == [1] and abs(data[0] - 192) < 20:
            seen.append(2)
    thread.join(timeout=3)
    source_code = source.wait(timeout=5)
    viewer_code = viewer.wait(timeout=5)
    if (seen != [1, 2] or source_code or viewer_code or len(submitted) != (120 if hd else 64)):
        raise RuntimeError(f"video check failed: sent={len(submitted)} received={len(arrivals)} "
                           f"changes={len(seen)} exits={source_code},{viewer_code}")
    print("Live window workers: two decoded changes, EOF and viewer retirement passed.")
    if hd:
        print(f"HD input {(len(submitted)-1)/(submitted[-1]-submitted[0]):.2f} fps")
        elapsed = arrivals[-1] - arrivals[0]
        print(f"1920x1080 target 30 fps: decoded {len(arrivals)}/120 frames, "
              f"{(len(arrivals)-1)/elapsed:.2f} fps over {elapsed:.2f}s")
        midpoint = (arrivals[0] + arrivals[-1]) / 2
        print(f"Decoded frames per half: {sum(t <= midpoint for t in arrivals)}, "
              f"{sum(t > midpoint for t in arrivals)}")
finally:
    timer.cancel()
    for child in (source, viewer):
        if child.poll() is None:
            child.kill()
        child.wait()

if not hd:
    subprocess.run([sys.executable, __file__, "--hd"], check=True, timeout=45)
