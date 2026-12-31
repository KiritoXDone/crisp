"""Check native history, settings or capture on an extended built-in display without taking focus."""

import argparse
import json
import struct
import subprocess as sp
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / "target/desktop-qa/macos"
THEMES = ("light", "dark", "rice-paper", "distant-hills")


def build(tmp):
    # Link the AppKit driver only to a standalone test executable. Resolve the
    # exact libraries from this build, including Cargo's per-package layouts.
    lines = sp.check_output([
        "cargo", "build", "--locked", "--message-format=json-render-diagnostics",
        "--config", 'profile.desktop-test.inherits="dev"', "--config", "profile.desktop-test.debug=0",
        "--profile", "desktop-test", "-p", "crisp-ui", "--features", "vision,media,sync,hardware-mp4",
    ], cwd=ROOT, text=True)
    paths, libs = set(), {}
    for event in map(json.loads, lines.splitlines()):
        if event["reason"] == "build-script-executed":
            paths.update(event["linked_paths"])
        if event["reason"] != "compiler-artifact":
            continue
        for path in map(Path, event["filenames"]):
            if path.suffix in (".rlib", ".dylib", ".rmeta"):
                paths.add("dependency=" + str(path.parent))
            if path.suffix == ".rlib":
                libs[event["target"]["name"]] = path
    obj, panel = tmp / "driver.o", tmp / "panel"
    sp.run(["clang", "-fobjc-arc", "-Wall", "-Werror", "-c", HERE / "macos_panels.m", "-o", obj], check=True)
    cmd = ["rustc", "--edition=2024", HERE / "macos_panels.rs", "-o", panel,
           "-C", f"link-arg={obj}", "-l", "framework=IOSurface", "-l", "framework=QuartzCore", "-l", "framework=AppKit"]
    for path in sorted(paths):
        cmd.extend(["-L", path])
    for name in ("crisp_ui", "crisp_ipc", "cpui", "crisp_core", "memmap2"):
        cmd.extend(["--extern", f"{name}={libs[name]}"])
    sp.run(cmd, cwd=ROOT, check=True)
    return panel


def decode(path, bmp):
    sp.run(["sips", "-s", "format", "bmp", path, "--out", bmp], check=True, stdout=sp.DEVNULL)
    data = bmp.read_bytes()
    offset, = struct.unpack_from("<I", data, 10)
    width, height, planes, bits = struct.unpack_from("<iiHH", data, 18)
    if (planes, bits) != (1, 32):
        raise ValueError(f"{path.name} needs a 32-bit BGRA surface")
    stride = width * 4
    rows = range(-height) if height < 0 else reversed(range(height))
    return width, [data[offset + y * stride:offset + (y + 1) * stride] for y in rows]


def check_history(folder, bmp):
    def selection(name):
        width, rows = decode(folder / (name + ".png"), bmp)
        if (width, len(rows)) != (896, 960):
            raise ValueError(f"Unexpected history size {width} x {len(rows)}")
        # Read the clear margin between text and numbered shortcuts at 2x.
        return [rows[y * 2][360 * 8:360 * 8 + 3] for y in (75, 109)]

    for name, size in (("history", (896, 960)), ("expanded", (896, 960)), ("resized", (1056, 1040))):
        width, rows = decode(folder / (name + ".png"), bmp)
        if (width, len(rows)) != size:
            raise ValueError(f"Unexpected {name} size {width} x {len(rows)}")
        # No text in the first six points of either card's toolbar.
        frame, card = bytes.fromhex("efebe9"), bytes.fromhex("fcfbfb")
        def at(x, y):
            return rows[2 * y][x * 8:x * 8 + 3]

        if at(5, 80) != frame or at(6, 80) != card or at(6, 6) != frame:
            raise ValueError(f"{name} is missing the Winc frame or rounded card")
        expected = [frame if name == "expanded" else card] * 6
        if [at(x, 44) for x in range(170, 176)] != expected:
            raise ValueError(f"{name} has an unexpected gap between cards")

    selected, idle = selection("history")
    if selected == idle or selection("selection")[1] != selected:
        raise ValueError("Single click did not move the selection")
    if selection("copied")[1] != selected or not (folder / "copy-2").is_file():
        raise ValueError("Double click did not copy the selected record and keep the list open")


def check_editor(folder, bmp):
    # Physical pixels relative to the 1280 x 640 selection, in draw order.
    background = bytes.fromhex("755437ff")
    custom = bytes.fromhex("de7b1aff")
    boxes = [(200, 200, 400, 320, bytes.fromhex("000000ff")),
             (480, 200, 680, 320, bytes.fromhex("ffffffff")),
             (760, 200, 960, 320, custom),
             (0, 480, 160, 560, custom), (640, 480, 880, 560, custom)]
    for name, count in (("crop", 0), ("black", 1), ("mosaic", 1), ("blur", 1),
                        ("white", 2), ("color", 2), ("manual", 3), ("scan", 5),
                        ("undo", 3), ("redo", 5), ("sanitized", 5)):
        width, rows = decode(folder / (name + ".png"), bmp)
        exported = name == "sanitized"
        if (width, len(rows)) != ((1280, 640) if exported else (1920, 1280)):
            raise ValueError(f"Unexpected {name} dimensions {width} x {len(rows)}")
        # Ignore the selection handles in the live view. The exported PNG
        # must match to the outermost pixel, including the clipped left box.
        x, top, inset = (0, 0, 0) if exported else (320, 160, 8)
        for y in range(inset, 640 - inset):
            row = bytearray(background * 1280)
            for left, start, right, end, color in boxes[:count]:
                if start <= y < end:
                    row[4 * left:4 * right] = color * (right - left)
            actual = rows[top + y][4 * x:4 * (x + 1280)]
            area = slice(4 * inset, 4 * (1280 - inset))
            if actual[area] != row[area]:
                col = next(i for i in range(area.start, area.stop) if actual[i] != row[i]) // 4
                raise ValueError(f"{name} differs from expected mask pixels at crop ({col}, {y})")


def check(folder, bmp):
    def read(name):
        width, rows = decode(folder / (name + ".png"), bmp)
        scale = width // 800
        if scale not in (1, 2) or width != scale * 800 or len(rows) != scale * 560:
            raise ValueError(f"Unexpected surface {width} x {len(rows)}")

        def pixel(x, y):
            start = x * scale * 4
            return rows[y * scale][start:start + 3]

        # The search caret blinks above the group and the scroll thumb fades
        # independently in the rightmost 12 pt. Compare everything else exactly.
        right = 4 * (width - 12 * scale)
        body = b"".join(row[:right] for row in rows[50 * scale:])
        return pixel, body

    idle, base = read("idle")
    middle, highlighted = read("middle")
    color = middle(440, 163)
    if idle(170, 159) == idle(170, 99):
        raise ValueError("Shortcuts did not become the active settings page")
    if color == idle(440, 163) or middle(220, 146) != idle(209, 146) or middle(779, 146) != idle(209, 146):
        raise ValueError("Missing row highlight or square outer corners")
    # The accent text lives to the left of the first keycap. Check the
    # actual rendered glyphs as well as the additional link hover surface.
    def accent_pixels(pixel):
        return sum(pixel(x, y)[0] - pixel(x, y)[2] > 40
                   for x in range(682, 711) for y in range(154, 172))

    link, _ = read("edit-link")
    if accent_pixels(idle) or min(accent_pixels(middle), accent_pixels(link)) < 10:
        raise ValueError("The inline Edit action must appear on row hover")
    if link(696, 155) == middle(696, 155) or link(440, 163) != color:
        raise ValueError("Edit must add its own hit highlight inside the hot row")
    for name in ("left", "right"):
        p, body = read(name)
        if body != highlighted or any(p(x, y) != color for x in (222, 440, 777) for y in (150, 163)):
            raise ValueError(f"{name} hover changed the row bounds or revealed a tooltip")
    for name in ("margin", "selected"):
        if read(name)[1] != base:
            raise ValueError(f"{name} kept the row hot or tinted the current category twice")
    for name, y in (("appearance", 128), ("about", 377), ("general", 99)):
        p, _ = read(name)
        if p(170, y) != idle(170, 159) or p(170, 159) != idle(170, 99):
            raise ValueError(f"Navigation did not switch to {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("themes", nargs="*", help="light, dark, rice-paper or distant-hills (default: all)")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--history", action="store_true", help="exercise a local clipboard fixture on a 2× built-in display")
    mode.add_argument("--editor", action="store_true", help="test capture masks on a 2× built-in display")
    args = parser.parse_args()
    if (args.editor or args.history) and args.themes:
        parser.error("theme names only apply to settings")
    if sys.platform != "darwin" or not set(args.themes).issubset(THEMES):
        parser.error("requires macOS and supported theme names")
    OUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=OUT) as work:
        tmp = Path(work)
        binary = build(tmp)
        cases = args.themes or THEMES
        if args.editor or args.history:
            cases = ("editor" if args.editor else "history",)
        for case in cases:
            folder = tmp / case
            folder.mkdir()
            try:
                sp.run([binary, case], cwd=folder, check=True, timeout=20)
                verify = {"editor": check_editor, "history": check_history}.get(case, check)
                verify(folder, tmp / "frame.bmp")
            finally:
                dest = OUT / "settings" / case if case in THEMES else OUT / case
                dest.mkdir(parents=True, exist_ok=True)
                for frame in folder.glob("*.png"):
                    frame.replace(dest / frame.name)
            print(f"PASS {case} · nonactivating built-in panel · {dest}", flush=True)


if __name__ == "__main__":
    main()
