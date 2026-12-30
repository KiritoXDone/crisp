"""Exercise AppKit cancel and retry, optionally with real mouse or keyboard input."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import struct
import subprocess as sp
import sys
import tempfile
import time
import zlib

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "target/desktop-qa/macos"
WIDTH, HEIGHT = 1536, 920
COLORS = [(46, 98, 180, 255), (10, 144, 117, 255)]


def build():
    source = ROOT / "tools/desktop/macos.m"
    # Changing the object path also invalidates Cargo's final link fingerprint.
    obj = OUT / ("mac-" + sha256(source.read_bytes()).hexdigest()[:16] + ".o")
    sp.run(["clang", "-fobjc-arc", "-Werror", "-c", source, "-o", obj], check=True)
    sp.run(["cargo", "rustc", "--locked", "--target-dir", ROOT / "target",
            "--config", 'profile.desktop-test.inherits="dev"', "--config", "profile.desktop-test.debug=0",
            "--profile", "desktop-test", "--bin", "crisp", "-p", "crisp",
            "--features", "sync,hardware-mp4", "--", "-C", f"link-arg={obj}"], cwd=ROOT, check=True)
    return ROOT / "target/desktop-test/crisp"


def fixture(path):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    row = b"\0" + b"".join(bytes(color) * (WIDTH // 2) for color in COLORS)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">2I5B", WIDTH, HEIGHT, 8, 6, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(row * HEIGHT)) + chunk(b"IEND", b""))


def check_png(path, root):
    # Decode outside Crisp using the OS image service. Check every pixel, including alpha.
    if not path.read_bytes().startswith(b"\x89PNG\r\n\x1a\n"):
        raise ValueError("Expected PNG")
    bmp = root / "decoded.bmp"
    sp.run(["/usr/bin/sips", "-s", "format", "bmp", path, "--out", bmp], check=True, stdout=sp.DEVNULL)
    data = bmp.read_bytes()
    offset, = struct.unpack_from("<I", data, 10)
    w, h, planes, bits = struct.unpack_from("<iiHH", data, 18)
    row = b"".join(bytes((b, g, r, a)) * (WIDTH // 2) for r, g, b, a in COLORS)
    if (w, abs(h), planes, bits) != (WIDTH, HEIGHT, 1, 32) or data[offset:] != row * HEIGHT:
        raise ValueError(f"ImageIO decoded unexpected dimensions or pixels in {path}")
    print(f"Verified {w * abs(h)} pixels in {path.name}", flush=True)


def run(binary, root, confirm, keyboard=False):
    env = dict(os.environ, CRISP_RUNTIME_DIR=str(root), CRISP_DATA_DIR=str(root / "data"),
               CRISP_NO_CLIPBOARD="1", CRISP_DESKTOP_TEST_DIR=str(root))
    env.pop("CRISP_DESKTOP_CONFIRM", None)
    env.pop("CRISP_DESKTOP_KEYBOARD", None)
    if confirm or keyboard:
        env["CRISP_DESKTOP_CONFIRM"] = "1"
    if keyboard:
        env["CRISP_DESKTOP_KEYBOARD"] = "1"

    def cli(*args):
        return sp.check_output([binary, *args], env=env, text=True, timeout=10)

    def wait_for(predicate, seconds=20):
        until = time.monotonic() + seconds
        while time.monotonic() < until and agent.poll() is None:
            if predicate():
                return
            time.sleep(0.1)
        raise RuntimeError(f"Desktop check failed or timed out. See {log}")

    source = root / "fixture.png"
    fixture(source)
    destination = root / ("crispfocus.png" if keyboard else "手动保存 01.png")
    log = OUT / "agent.log"
    with log.open("w") as stream:
        agent = sp.Popen([binary, "agent", "--no-clipboard"], env=env, stdout=stream, stderr=stream)
        try:
            wait_for((root / "agent.sock").is_socket)
            cli("prefs", "--lang", "en")
            saved = Path(json.loads(cli("capture", "--file", source, "--action", "save"))["saved_path"])
            check_png(saved, root)
            originals = set(root.rglob("*.png"))
            cli("recall")
            if keyboard:
                wait_for(lambda: "ready for filename" in log.read_text())
                print("Without clicking, type crispfocus in the first picker. Wait for the next prompt.", flush=True)
                wait_for(lambda: "first picker received filename" in log.read_text(), 90)
                print("Filename received. Press Escape in the picker.", flush=True)
            wait_for(lambda: "native picker reopened" in log.read_text(), 90 if keyboard else 20)
            if originals != set(root.rglob("*.png")) or "leases=1 " not in cli("status"):
                raise RuntimeError("Cancel wrote a file or lost the editor")
            print("Cancelled the native Save PNG picker and reopened it from the editor", flush=True)
            if confirm or keyboard:
                action = "Press Return" if keyboard else "Click Save"
                print(f"Set the filename to {destination.stem}, use Cmd+Shift+G to go to {root}. "
                      f"{action} to save {destination.name}.", flush=True)
                wait_for(lambda: "editor closed" in log.read_text(), 90)
                if not destination.is_file():
                    raise RuntimeError(f"The editor closed without saving {destination}")
                check_png(destination, root)
                if "leases=0 " not in cli("status"):
                    raise RuntimeError("Save did not release the editor lease")
                print("Confirmed the chosen destination and editor shutdown")
            else:
                wait_for(lambda: "editor retained" in log.read_text())
                if originals != set(root.rglob("*.png")) or "leases=1 " not in cli("status"):
                    raise RuntimeError("Second cancel wrote a file or lost the editor")
                print("Second cancel kept the editor open. Native confirmation was not exercised.")
        finally:
            if agent.poll() is None:
                try:
                    cli("shutdown")
                    agent.wait(timeout=5)
                except (sp.SubprocessError, OSError):
                    agent.terminate()
                    agent.wait(timeout=5)
                    raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--confirm", action="store_true", help="wait for a real Save click on the second picker")
    mode.add_argument("--keyboard", action="store_true", help="verify typing, Escape and Return on an isolated desktop")
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("requires a macOS graphical session")
    OUT.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="crisp-mac-") as tmp:
        run(build(), Path(tmp), args.confirm, args.keyboard)
