"""Native desktop driver. Run through linux_smoke.sh, never on a user's display."""

import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess as sp
import sys
import time
from contextlib import contextmanager, nullcontext

from PIL import Image, ImageChops, ImageGrab


HISTORY = "Clipboard history"
SETTINGS = "Crisp settings"
CAPTURE = "Crisp Capture"
PICKER = "Save PNG"
BACKGROUND = (36, 104, 172)
MASK_COLOR = (26, 123, 206)
FIRST = "Crisp QA · first item"
SECOND = "Crisp QA · 第二条"
HOME = Path.home()
RUNTIME = Path(f"/tmp/crisp-{os.getuid()}")
WAYLAND = os.environ.get("XDG_SESSION_TYPE") == "wayland"
BACKEND = sys.argv[3] if len(sys.argv) > 3 else ""
COMPOSITED_X11 = BACKEND == "x11-composited"
SCALE = 2 if BACKEND == "wayland-2x" else 1
SNAP = sys.argv[4:5] == ["snap"]
WINC = sys.argv[5] if SNAP and len(sys.argv) > 5 else ""
ROOT_SETTER = "hsetroot" if COMPOSITED_X11 else "xsetroot"
INPUT_ENV = os.environ.copy()


def run(*args, **kwargs):
    return sp.run(args, timeout=10, check=True, text=True, stdout=sp.PIPE, **kwargs).stdout.strip()


def wait(description, probe, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = probe()
        if result:
            return result
        time.sleep(0.08)
    raise AssertionError(f"Timed out waiting for {description}")


@contextmanager
def process(name, *args):
    with (OUT / f"{name}.log").open("a") as log:
        child = sp.Popen(args, stdout=log, stderr=log, cwd=HOME, start_new_session=True)
        try:
            yield child
        finally:
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGTERM)
                try:
                    child.wait(3)
                except sp.TimeoutExpired:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait()


def cli(*args):
    return run(BIN, *args)


def board():
    return json.loads(cli("clip", "list"))


def prefs():
    return json.loads(cli("prefs"))["controls"]


def status():
    return dict(pair.split("=") for pair in cli("status").split())


@contextmanager
def agent(*args):
    with process("agent", BIN, *args) as child:
        def ready():
            if child.poll() is not None:
                raise AssertionError("Crisp exited during startup. See agent.log")
            return (RUNTIME / "agent.sock").is_socket()

        wait("agent socket", ready)
        assert int(status()["agent_pid"]) == child.pid
        try:
            yield
        except Exception:
            print("Agent state on failure", status())
            shot("failure")
            raise
        finally:
            if child.poll() is None:
                cli("shutdown")
                assert child.wait(timeout=6) == 0


def shot(name):
    time.sleep(0.18)
    path = OUT / f"{name}.png"
    if WAYLAND:
        run("grim", path)
        with Image.open(path) as image:
            return image.convert("RGB")
    image = ImageGrab.grab(xdisplay=os.environ["DISPLAY"])
    image.save(path)
    return image


def xd(*args):
    return run("xdotool", *map(str, args), env=INPUT_ENV)


def window(title):
    if WAYLAND:
        nodes = [json.loads(run("swaymsg", "-r", "-t", "get_tree"))]
        while nodes:
            node = nodes.pop()
            if node["name"] == title and node["visible"]:
                assert node["shell"] == "xdg_shell", node["shell"]
                return node
            nodes.extend(node["nodes"] + node["floating_nodes"])
        return None
    result = sp.run(["xdotool", "search", "--onlyvisible", "--name", f"^{title}$"],
                    text=True, capture_output=True, timeout=3)
    return result.stdout.strip() if result.returncode == 0 else None


def opened(title):
    wid = wait(title, lambda: window(title))
    time.sleep(0.2)
    return wid


def closed(title):
    wait(f"{title} to close", lambda: not window(title))


def click(title, x, y):
    # Coordinates are client-relative, independent of WM borders or window placement.
    wid = window(title)
    assert wid, f"No {title} to click"
    if WAYLAND:
        rect = wid["rect"]
        xd("mousemove", (rect["x"] + x) * SCALE, (rect["y"] + y) * SCALE, "sleep", ".07", "click", 1)
    else:
        xd("mousemove", "--window", wid, x, y, "sleep", ".07", "click", 1)


def drag(x0, y0, x1, y1):
    xd("mousemove", x0, y0, "sleep", ".08", "mousedown", 1, "sleep", ".09",
       "mousemove", (x0 + x1) // 2, (y0 + y1) // 2, "sleep", ".09",
       "mousemove", x1, y1, "sleep", ".09", "mouseup", 1, "sleep", ".15")


def key(chord):
    xd("key", "--delay", 30, chord)
    time.sleep(0.15)


def geometry(title):
    wid = window(title)
    assert wid, f"Lost {title} while reading window geometry"
    if WAYLAND:
        return tuple(wid["rect"][key] for key in ("x", "y", "width", "height"))
    info = run("xwininfo", "-id", wid)
    x, y = map(int, re.findall(r"Absolute upper-left [XY]:\s+(-?\d+)", info))
    w, h = map(int, re.findall(r"(?:Width|Height):\s+(\d+)", info))
    return x, y, w, h


def content(image, title, box):
    x, y, _, _ = geometry(title)
    a, b, c, d = box
    return image.crop((x + a, y + b, x + c, y + d))


def copy_text(text):
    command = ["wl-copy"] if WAYLAND else ["xclip", "-selection", "clipboard", "-in"]
    # Both clipboard owners fork and keep their parent's pipes open.
    sp.run(command, text=True, input=text, check=True, timeout=5,
           stdout=sp.DEVNULL, stderr=sp.DEVNULL)


def paste_text():
    return run("wl-paste", "-n") if WAYLAND else run("xclip", "-selection", "clipboard", "-o")


def first_run():
    opened(SETTINGS)
    assert not window(HISTORY) and board()["paused"]
    click(SETTINGS, 774, 26)
    closed(SETTINGS)
    assert board()["paused"] and not window(HISTORY)
    cli("ui")
    opened(SETTINGS)
    shot("01-setup")
    copy_text("Private during setup")
    for step in ("02-features", "03-finish"):
        click(SETTINGS, 720, 526)
        shot(step)
    click(SETTINGS, 720, 526)
    opened(HISTORY)
    closed(SETTINGS)
    assert prefs()["setup_complete"] and not board()["paused"]
    assert board()["total_events"] == 0
    print("PASS First launch paused monitoring until setup finished, then opened history")


def history():
    for text in (FIRST, SECOND):
        copy_text(text)
        wait(text, lambda: any(hit["preview_text"] == text for hit in board()["hits"]))
    assert [hit["preview_text"] for hit in board()["hits"]] == [SECOND, FIRST]
    key("ctrl+f")
    key("Delete")
    key("BackSpace")
    assert board()["total_events"] == 2

    def inspector(name):
        # This region is empty in list mode and contains content or formats in split mode.
        return content(shot(name), HISTORY, (517, 201, 900, 399))

    before = inspector("04-list")
    click(HISTORY, 352, 156)
    preview = inspector("05-preview")
    assert ImageChops.difference(before, preview).getbbox(), "No preview after row click"
    click(HISTORY, 611, 171)
    info = inspector("06-info")
    assert ImageChops.difference(preview, info).getbbox(), "Info tab did not change"
    key("Escape")
    assert not ImageChops.difference(preview, inspector("07-back-content")).getbbox()
    key("Escape")
    collapsed = inspector("07-back-list")
    assert ImageChops.difference(before, collapsed).getbbox() is None, "Esc did not collapse"
    click(HISTORY, 352, 156)
    time.sleep(0.15)
    click(HISTORY, 887, 68)
    wait("Copy", lambda: paste_text() == FIRST)
    wait("history reorder", lambda: board()["hits"][0]["preview_text"] == FIRST)
    assert window(HISTORY) and board()["total_events"] == 2
    # A use-count refresh moves the copied row. Both the preview and the next
    # action must still refer to the original event, without reselecting it.
    assert not ImageChops.difference(preview, inspector("08-copy")).getbbox()
    click(HISTORY, 823, 172)
    closed(HISTORY)
    assert paste_text() == FIRST
    print("PASS Native clipboard, preview, Info, Esc, Copy and Copy & close")


def window_controls():
    # Winc places 28px buttons on a 30px pitch, 12px from the top and right.
    x, y, w, h = geometry(SETTINGS)
    assert (w, h) == (800, 560)
    xd("mousemove", x + w - 26, y + 26, "sleep", ".15")
    hover = content(shot("09-hover"), SETTINGS, (w - 40, 12, w - 12, 40))
    assert sum(r > g + 50 and r > b + 50 for r, g, b in hover.getdata()) > 500
    if WAYLAND:
        # Sway leaves maximize/minimize to the compositor's tiling policy.
        run("swaymsg", '[title="^Crisp settings$"] fullscreen enable')
        wait("fullscreen", lambda: geometry(SETTINGS)[2:] == (1440, 900))
        xd("mousemove", 1414, 26)
        header = content(shot("09-fullscreen"), SETTINGS, (1338, 12, 1428, 40))
        assert len(header.getcolors()) == 1, "Caption buttons remained in fullscreen"
        run("swaymsg", '[title="^Crisp settings$"] fullscreen disable')
        wait("restored floating window", lambda: geometry(SETTINGS) == (x, y, w, h))
    else:
        wid = window(SETTINGS)
        assert "0, 0, 0, 0" in run("xprop", "-id", wid, "_NET_FRAME_EXTENTS")
        click(SETTINGS, w - 86, 26)
        wait("iconified", lambda: "Iconic" in run("xprop", "-id", wid, "WM_STATE"))
        xd("windowactivate", "--sync", wid)
        opened(SETTINGS)
        click(SETTINGS, w - 56, 26)
        wait("maximize", lambda: geometry(SETTINGS) == (0, 0, 1440, 900))
        shot("09-maximized")
        click(SETTINGS, 1440 - 56, 26)
        wait("restore", lambda: geometry(SETTINGS) == (x, y, w, h))
        for size in [(1440, 900), (w, h)]:
            xd("mousemove", "--window", wid, 480, 26, "sleep", ".1",
               "click", "--repeat", 2, "--delay", 80, 1)
            wait("title double-click", lambda: geometry(SETTINGS)[2:] == size)
            time.sleep(.4)
        print("PASS X11 single frame, minimize, maximize, restore and title double-click")
    # Without a system border the client must still initiate move and resize.
    drag(x + 480, y + 26, x + 535, y + 66)
    wait("title drag", lambda: geometry(SETTINGS)[:2] != (x, y))
    x, y, w, h = geometry(SETTINGS)
    drag(x + w - 2, y + h - 2, x + w + 50, y + h + 44)
    wait("corner resize", lambda: geometry(SETTINGS)[2] > w and geometry(SETTINGS)[3] > h)
    shot("09-resized")
    click(SETTINGS, geometry(SETTINGS)[2] - 26, 26)
    closed(SETTINGS)
    assert window(HISTORY)
    print("PASS Native caption hover, move, resize and close with history still open")


def startup():
    if WAYLAND:
        cli("history")
    else:
        key("ctrl+alt+v")
    opened(HISTORY)
    click(HISTORY, 802, 26)
    opened(SETTINGS)
    shot("09-settings")
    click(SETTINGS, 85, 61)
    time.sleep(0.15)
    # The disposable XDG profile owns the login item. Changing it must leave
    # the adjacent global shortcuts and clipboard preferences alone.
    assert Path(os.environ["XDG_CONFIG_HOME"]) == HOME / "config"
    before = prefs()
    assert cli("autostart", "status") == "disabled"
    for expected in ("enabled", "disabled"):
        click(SETTINGS, 750, 189)  # Launch at login
        wait(f"login item {expected}", lambda: cli("autostart", "status") == expected)
    assert prefs() == before
    click(SETTINGS, 750, 299)  # Pause history on startup
    wait("pause-on-start preference", lambda: prefs()["pause_on_start"])
    assert prefs() == {**before, "pause_on_start": True}
    assert not board()["paused"]
    shot("10-startup")
    window_controls()
    click(HISTORY, 894, 26)
    closed(HISTORY)
    print("PASS Reopened history and persisted startup settings without pausing")


def picker(name, path=None):
    key("ctrl+s")
    dialog = opened(PICKER)
    if WAYLAND:
        assert dialog["focused"], "No keyboard focus on native chooser"
    else:
        assert xd("getactivewindow", "getwindowname") == PICKER
    if path:
        key("ctrl+a")
        xd("type", "--delay", 8, str(path))
    image = shot(name)
    assert image.getpixel((540, 310)) != (0, 0, 0), "Overlay still covers native chooser"
    key("Return" if path else "Escape")
    closed(PICKER)


def verify_png(path):
    with Image.open(path) as image:
        assert image.format == "PNG" and image.size == (640, 320), (image.format, image.size)
        image.load()
        # The UI includes the drag endpoint. PIL boxes exclude the right and bottom edge.
        expected = Image.new("RGB", image.size, BACKGROUND)
        expected.paste((0, 0, 0), (199, 143, 306, 206))
        expected.paste(MASK_COLOR, (390, 77, 490, 141))
        diff = ImageChops.difference(image.convert("RGB"), expected)
        assert not diff.getbbox(), f"Unexpected exported pixels at {diff.getbbox()}"
        assert image.convert("RGBA").getchannel("A").getextrema() == (255, 255)
    print("PASS Decoded 640x320 PNG, every background, redaction and alpha pixel matched")


def select_and_redact():
    xd("mousemove", 405, 154)
    if WAYLAND:
        cli("capture", "--live")
        wait("Wayland capture", lambda: status()["leases"] == "1")
        time.sleep(0.35)
        # Sway's tree contains XDG windows only. A live capture is a layer surface.
        assert not window(CAPTURE)
    else:
        key("ctrl+alt+a")
        opened(CAPTURE)
    editor = status()["ui_pid"]
    drag(300, 145, 939, 464)
    if WAYLAND:
        # Sway grants OnDemand keyboard focus on a real click. The initial
        # selection drag requested keyboard interactivity for this layer.
        xd("mousemove", 575, 280, "sleep", ".1", "click", 1)
    key("x")  # Secure redaction is black and has exact pixel boundaries.
    drag(499, 288, 605, 350)
    return editor


def capture():
    editor = select_and_redact()
    count = board()["total_events"]
    initial = shot("11-mask-tools")
    assert initial.getpixel((540, 310)) == (0, 0, 0)
    assert initial.getpixel((740, 250)) == BACKGROUND
    # Click the palette next to the six swatches. The hex field must accept
    # letters that would normally trigger tools while the canvas has focus.
    xd("mousemove", 728, 543, "sleep", ".1", "click", 1)
    xd("type", "--delay", 50, "1a7bce")
    editing = shot("11-mask-color")
    crop = (300, 145, 940, 465)
    assert not ImageChops.difference(initial.crop(crop), editing.crop(crop)).getbbox(), \
        "The color editor covered the selection despite space below the palette"
    key("Return")
    drag(690, 222, 789, 285)
    assert shot("11-mask-applied").getpixel((740, 250)) == MASK_COLOR
    key("ctrl+z")
    undone = shot("11-mask-undone")
    assert undone.getpixel((740, 250)) == BACKGROUND
    assert undone.getpixel((540, 310)) == (0, 0, 0)
    key("ctrl+shift+z")

    def check_selection(name):
        image = shot(name)
        assert image.getpixel((540, 310)) == (0, 0, 0), "Redaction missing"
        assert image.getpixel((740, 250)) == MASK_COLOR, "Custom mask changed"
        assert image.getpixel((350, 175)) == BACKGROUND, "Selection lost"
        state = status()
        assert state["ui_pid"] == editor and state["leases"] == "1"
        assert board()["total_events"] == count

    check_selection("11-selection")
    print("PASS Manual black and custom-color masks, keyboard focus, undo and redo")

    picker("12-cancel-dialog")
    check_selection("13-cancelled")
    if WAYLAND:
        xd("mousemove", 478, 497, "sleep", ".1", "click", 1)  # Crop tool

    # Force an actual agent write error after the chooser has returned successfully.
    locked = HOME / "locked"
    locked.mkdir(mode=0o500)
    picker("14-locked-dialog", locked / "blocked.png")
    wait("agent write rejection", lambda: "Permission denied" in (OUT / "agent.log").read_text())
    assert not list(locked.iterdir())
    check_selection("15-failed")
    if WAYLAND:
        # Export releases the keyboard. Select a tool and refocus the selection.
        xd("mousemove", 478, 497, "sleep", ".1", "click", 1,
           "mousemove", 575, 280, "sleep", ".1", "click", 1)
    print("PASS Cancel and denied write both kept the original editor and added no event")

    path = HOME / "confirmed crop.png"
    picker("16-retry-dialog", path.with_suffix(""))
    wait("chosen PNG", path.is_file)
    wait("capture lease release", lambda: status()["leases"] == "0")
    if not WAYLAND:
        closed(CAPTURE)
    verify_png(path)
    assert not (HOME / "data/crisp/captures").exists()
    shutil.move(path, OUT / "confirmed-crop.png")
    assert board()["total_events"] == count + 1
    assert len([hit for hit in board()["hits"] if hit["origin"] == "Capture"]) == 1
    assert status()["leases"] == "0"


def recent_capture():
    cli("history")
    opened(HISTORY)
    click(HISTORY, 740, 26)
    time.sleep(0.25)
    shot("17-launcher")
    # The launcher keeps the six tools in a centered row below its 2x2 grid.
    _, _, width, height = geometry(HISTORY)
    tools_y = height // 2 + 99
    click(HISTORY, width // 2 + 63, tools_y)
    collage = "Collage and split"
    opened(collage)
    shot("17-collage")
    click(collage, geometry(collage)[2] - 26, 26)
    closed(collage)
    assert window(HISTORY)
    click(HISTORY, width // 2 - 63, tools_y)
    def has_thumbnail():
        thumbnail = content(shot("17-recent"), HISTORY, (140, 110, 310, 198))
        return any(color == BACKGROUND and n > 2000 for n, color in thumbnail.getcolors(100000))
    wait("recent capture thumbnail", has_thumbnail)
    # The exported file was moved. Click the image itself, not its source caption.
    click(HISTORY, 222, 160)
    opened(CAPTURE)
    shot("18-reopened")
    # Also exercise a regular XDG toplevel on Wayland, including xdg-foreign.
    picker("18-reopened-picker")
    opened(CAPTURE)
    key("Escape")
    closed(CAPTURE)
    assert status()["leases"] == "0"
    print("PASS Recent thumbnail reopened the stored capture after moving its export")


def wayland_focus():
    # A second XDG client exposes focus loss on Sway if a pointer press sends
    # a redundant keyboard-interactivity request to an already focused layer.
    with process("background", "zenity", "--info", "--title=Background",
                 "--text=Another application", "--width=1440", "--height=900"):
        opened("Background")
        run("swaymsg", "[title=^Background$] floating disable")
        editor = select_and_redact()
        picker("16-covered-picker")
        image = shot("16-covered-restored")
        assert image.getpixel((540, 310)) == (0, 0, 0)
        assert editor == status()["ui_pid"]
        xd("mousemove", 478, 497, "sleep", ".1", "click", 1)
        key("Escape")
        wait("overlay dismissal", lambda: status()["leases"] == "0")
        wait("focus returned after Esc", lambda: window("Background")["focused"])
        assert board()["total_events"] == 3
    print("PASS Focus and original selection restored over another Wayland window")


@contextmanager
def desktop_preferences():
    # The fake service owns only this temporary bus. Keep the regular desktop
    # run independent of portal availability and never replace a user's portal.
    import dbus.service
    from dbus.mainloop.glib import DBusGMainLoop
    from gi.repository import GLib
    from threading import Event, Thread

    interface = "org.freedesktop.portal.Settings"
    namespace = "org.gnome.desktop.wm.preferences"
    read = Event()

    class Preferences(dbus.service.Object):
        @dbus.service.method(interface, in_signature="ss", out_signature="v")
        def ReadOne(self, schema, key):
            assert (schema, key) == (namespace, "button-layout")
            read.set()
            return dbus.String("close,minimize,maximize:", variant_level=1)

        @dbus.service.signal(interface, signature="ssv")
        def SettingChanged(self, schema, key, value):
            pass

    path = HOME / "layout-bus"
    address = f"unix:path={path}"
    with process("layout-bus", "dbus-daemon", "--session", "--nofork", "--address=" + address):
        wait("private bus", path.is_socket)
        bus = dbus.bus.BusConnection(address, mainloop=DBusGMainLoop())
        name = dbus.service.BusName("org.freedesktop.portal.Desktop", bus)
        settings = Preferences(name, "/org/freedesktop/portal/desktop")
        loop = GLib.MainLoop()
        thread = Thread(target=loop.run, daemon=True)
        thread.start()
        old = os.environ["DBUS_SESSION_BUS_ADDRESS"]
        os.environ["DBUS_SESSION_BUS_ADDRESS"] = address
        try:
            def update(value):
                GLib.idle_add(settings.SettingChanged, namespace, "button-layout", value)

            yield read, update
        finally:
            os.environ["DBUS_SESSION_BUS_ADDRESS"] = old
            loop.quit()
            thread.join(timeout=2)
            bus.close()


def desktop_layout():
    with desktop_preferences() as (read, update), agent("agent"):
        cli("ui")
        opened(HISTORY)
        assert read.wait(3), "UI did not consult the desktop's window controls"
        pid = status()["ui_pid"]
        x, y, w, _ = geometry(HISTORY)

        def check_close(center, label):
            xd("mousemove", x + center, y + 26)
            region = content(shot(label), HISTORY, (center - 14, 12, center + 14, 40))
            return sum(r > g + 50 and r > b + 50 for r, g, b in region.getdata()) > 500

        wait("left close button", lambda: check_close(26, "20-left"))
        update(":minimize,maximize,close")
        wait("live change to right", lambda: check_close(w - 26, "21-right"))
        assert status()["ui_pid"] == pid
        update("close:minimize,maximize")
        wait("split controls", lambda: check_close(26, "22-split"))
        click(HISTORY, 26, 26)
        closed(HISTORY)
    print("PASS Desktop button order at launch and live D-Bus changes without restarting the UI")


def recording():
    # Use an off-centre region. A compositor-centred border or control strip
    # would end up in the recording even if its window looks transparent.
    def progress():
        return json.loads(cli("record", "status"))

    def press(x, y):
        xd("mousemove", x * SCALE, y * SCALE, "sleep", ".12", "click", 1)

    # Sway reports window geometry in logical points. The input device,
    # inclusive selection endpoints and exported image use physical pixels.
    left, top = 420 * SCALE, 277 * SCALE
    width, height = 320 * SCALE, 180 * SCALE
    stroke = (left - 2, 320 * SCALE)
    cli("record", "select")
    wait("recording selection", lambda: status()["leases"] == "1")
    time.sleep(.5 * SCALE)
    drag(left, top, left + width - 1, top + height - 1)
    shot("23-record-select")
    press(628, 489)  # Start GIF with the default countdown
    wait("live frames", lambda: progress()["frames"] >= 6, timeout=12)
    xd("mousemove", 100, 100)
    live = shot("24-record-live")
    border = WAYLAND or COMPOSITED_X11
    assert live.getpixel(stroke) == ((255, 72, 85) if border else BACKGROUND), "Recording border"
    press(562, 492)  # Pause
    time.sleep(.4)
    paused = progress()
    assert paused["active"]
    second = (21, 134, 87)
    if WAYLAND:
        run("swaymsg", "output * bg #158657 solid_color")
    else:
        run(ROOT_SETTER, "-solid", "#158657")
        if COMPOSITED_X11:
            # Damage the old root pixmap even if no ordinary window moved.
            run("xrefresh")

    def paused_scene():
        image = shot("25-record-paused")
        return image.getpixel((637 * SCALE, 362 * SCALE)) == second and image.getpixel(stroke) == (
            (240, 165, 43) if border else second
        )

    wait("second background and paused border", paused_scene)
    assert progress()["frames"] == paused["frames"], "Pause did not stop frame acquisition"
    press(562, 492)
    wait("resume", lambda: progress()["frames"] >= paused["frames"] + 6)
    press(946, 492)  # Stop

    preview = "Crisp recording"
    opened(preview)
    shot("26-record-preview")
    click(preview, geometry(preview)[2] - 26, 26)
    shot("27-record-discard")
    assert window(preview) and not progress()["output_path"]
    key("Escape")
    assert window(preview)
    click(preview, 810, 590)  # Save the recording after cancelling discard
    closed(preview)
    path = Path(wait("GIF export", lambda: progress()["output_path"]))
    shutil.copyfile(path, OUT / "recorded.gif")
    colors = []
    with Image.open(path) as image:
        assert image.format == "GIF" and image.size == (width, height), image.size
        for index in range(image.n_frames):
            image.seek(index)
            frame = image.convert("RGB")
            color = frame.getpixel((0, 0))
            assert frame.getcolors(1) == [(width * height, color)], f"Overlay in frame {index}"
            if not colors or colors[-1] != color:
                colors.append(color)
    assert colors == [BACKGROUND, second], colors
    print(f"PASS Recording placement, pause, resume, cancel discard and decoded {width}x{height} GIF frames")


def snapping():
    from io import BytesIO

    def capture(mode, cursor, label=None):
        cli("prefs", "--snap", mode)
        assert json.loads(cli("prefs")).get("controls", {}).get("snap_mode", "Smart").lower() == mode
        xd("mousemove", 55, 70)
        # A toolkit can change its focus ring after the last capture. The
        # reference is the live desktop immediately before this acquisition.
        source = shot(f"snap-source-{label or mode}")
        cli("capture", "--live")
        wait("capture lease", lambda: status()["leases"] == "1")
        time.sleep(.45)
        xd("mousemove", *cursor)
        time.sleep(.3)
        return source

    def outline(name, box):
        image = shot(name)
        rgb = (39, 140, 255)
        if box is None:
            assert rgb not in image.getdata(), name
            return
        x, y, w, h = box
        for point in [(x, y + 10), (x + 10, y), (x + w - 1, y + 10), (x + 10, y + h - 1)]:
            assert image.getpixel(point) == rgb, (name, point, image.getpixel(point), box)

    def export(name, box, source):
        key("Return")
        wait("committed capture", lambda: status()["leases"] == "0")
        command = (["wl-paste", "--type", "image/png"] if WAYLAND else
                   ["xclip", "-selection", "clipboard", "-o", "-t", "image/png"])
        data = sp.check_output(command, timeout=5)
        (OUT / f"{name}.png").write_bytes(data)
        image = Image.open(BytesIO(data)).convert("RGB")
        x, y, w, h = box
        assert image.size == (w, h), (name, image.size, box)
        assert ImageChops.difference(image, source.crop((x, y, x + w, y + h))).getbbox() is None, name
        print("PASS", name, box, "exact clipboard PNG pixels")

    def physical(x, y, w, h):
        return ((wx + x) * SCALE, (wy + y) * SCALE, w * SCALE, h * SCALE)

    no_bus = "unix:path=" + str(HOME / "absent-bus")
    if WINC:
        # Pixel-only test against the real Winc 0.4.0 settings window.
        # Coordinates below are expectations, never sent to the detector.
        os.environ["AT_SPI_BUS_ADDRESS"] = no_bus
        with process("winc", WINC):
            opened("Winc")
            time.sleep(2)  # first launch animation
            _, _, width, height = geometry("Winc")
            click("Winc", width - 27, height - 13)  # Settings gear
            opened("Settings")
            wx, wy, ww, wh = geometry("Settings")
            assert (ww, wh) == (800, 560), (ww, wh)
            cases = [
                ("search", (10, 12, 182, 28), (80, 25)),
                ("sidebar", (8, 48, 184, 28), (92, 62)),
                ("card", (220, 160, 560, 108), (450, 180)),
                ("track", (734, 178, 32, 18), (750, 187)),
                ("thumb", (734, 178, 32, 18), (757, 187)),
            ]
            with agent("agent"):
                for name, box, (x, y) in cases:
                    cursor = ((wx + x) * SCALE, (wy + y) * SCALE)
                    source = capture("smart", cursor, name)
                    shot("hover-" + name)
                    xd("click", 1)
                    time.sleep(.2)
                    export("winc-" + name, physical(*box), source)
        return

    # The GTK card has visible edges. Its borderless button needs AT-SPI.
    title = "Crisp snap fixture"
    os.environ.pop("GTK_A11Y", None)
    os.environ["GTK_MODULES"] = "gail:atk-bridge"
    with process("gtk", sys.executable, Path(__file__).with_name("linux_snap_fixture.py").resolve()):
        opened(title)
        wx, wy, ww, wh = geometry(title)

        button = physical(186, 174, 166, 64)
        card = physical(130, 100, 460, 300)
        cursor = (button[0] + 24 * SCALE, button[1] + 22 * SCALE)
        xd("mousemove", 55, 70)
        time.sleep(.55)
        with agent("agent"):
            source = capture("smart", cursor)
            outline("snap-button", button)
            key("Tab")
            outline("snap-card", card)
            key("shift+Tab")
            outline("snap-back", button)
            key("u")
            outline("snap-suspended", None)
            key("u")
            outline("snap-resumed", button)
            xd("click", 1)
            time.sleep(.2)
            export("snap-commit", button, source)
            source = capture("off", cursor)
            outline("snap-off", None)
            xd("click", 1)
            outline("snap-no-click", None)
            key("u")
            outline("snap-once", button)
            x, y = cursor
            drag(x, y, x + 259, y + 169)
            export("snap-drag", (x, y, 260, 170), source)
            assert prefs()["snap_mode"] == "Off"
            capture("window", cursor)
            outline("snap-window", None if WAYLAND else physical(0, 0, ww, wh))
            key("Escape")
            wait("cancel", lambda: status()["leases"] == "0")
            print("PASS Window-only mode and cancel")

        # Same real GTK application, but this agent cannot reach its AT-SPI
        # bus. No pixels, rectangles or probe results are injected.
        os.environ["AT_SPI_BUS_ADDRESS"] = no_bus
        with agent("agent"):
            assert prefs()["snap_mode"] == "Window"
            source = capture("smart", cursor, "edges")
            outline("snap-edges", card)
            xd("click", 1)
            time.sleep(.2)
            export("snap-visual-fallback", card, source)


def desktop():
    if SNAP:
        return snapping()
    with agent():
        first_run()
        history()
        startup()
        capture()
        if WAYLAND:
            wayland_focus()
        recent_capture()
    with agent("agent"):
        assert status()["ui_pid"] == "0" and board()["paused"]
        copy_text("Private while paused")
        time.sleep(0.45)
        assert board()["total_events"] == 3
        cli("ui")
        opened(HISTORY)
        assert not window(SETTINGS)
        shot("19-restart")
        cli("clip", "resume")
        copy_text("After resume")
        wait("new clip after resume", lambda: board()["total_events"] == 4)
        assert not any("Private" in row["preview_text"] for row in board()["hits"])
    print("PASS Background agent, persisted pause on startup, desktop reopen and resume")
    desktop_layout()
    with agent("agent"):
        recording()


def sway():
    # Only the compositor and xdotool use the outer X server. No Xwayland
    # bridge, X11 environment or other route to X11 is available to Crisp.
    config = HOME / "sway.conf"
    mode = f"{1440 * SCALE}x{900 * SCALE}"
    config.write_text(f"""output * mode {mode} scale {SCALE}
output * bg #2468ac solid_color
xwayland disable
default_border none
bindsym Mod1+F4 kill
for_window [title="^Clipboard history$"] floating enable, resize set 920 600, move position center
for_window [title="^Crisp settings$"] floating enable, resize set 800 560, move position center
for_window [title="^Settings$"] floating enable, resize set 800 560, move position center
for_window [title="^(Crisp recording|Collage and split)$"] floating enable, move position center
""")
    os.environ.update(WLR_BACKENDS="x11", WLR_RENDERER="pixman", WLR_X11_OUTPUTS="1")
    with process("sway", "sway", "-c", config):
        runtime = Path(os.environ["XDG_RUNTIME_DIR"])

        def socket(pattern):
            return wait(pattern, lambda: next((p for p in runtime.glob(pattern) if p.is_socket()), None))

        os.environ["SWAYSOCK"] = str(socket("sway-ipc.*.sock"))
        os.environ["WAYLAND_DISPLAY"] = socket("wayland-*").name
        output = wait("Sway output", lambda: re.search(
            rf"(0x[0-9a-f]+).*{mode}\+0\+0", run("xwininfo", "-root", "-tree")))
        xd("windowfocus", output[1])
        del os.environ["DISPLAY"], os.environ["XAUTHORITY"]
        if SCALE == 2:
            assert json.loads(run("swaymsg", "-r", "-t", "get_outputs"))[0]["scale"] == 2
        if SCALE == 2 and not SNAP:
            with agent("agent"):
                recording()
        else:
            desktop()


def main():
    # An explicit CRISP_RUNTIME_DIR disables native monitoring on Linux. Reserve a
    # fresh endpoint atomically and refuse to interact with any existing agent.
    if not HOME.name.startswith("crisp-desktop.") or os.environ.get("CRISP_RUNTIME_DIR"):
        raise SystemExit("Run linux_smoke.sh on a disposable guest")
    try:
        RUNTIME.mkdir(mode=0o700)
    except FileExistsError:
        raise SystemExit(f"Refusing to use existing endpoint {RUNTIME}") from None
    try:
        (OUT / "agent.log").write_text("")
        if WAYLAND:
            sway()
        else:
            with process("openbox", "openbox", "--sm-disable"):
                wait("Openbox", lambda: "window id" in run("xprop", "-root", "_NET_SUPPORTING_WM_CHECK"))
                compositor = process("xcompmgr", "xcompmgr", "-n") if COMPOSITED_X11 else nullcontext()
                with compositor:
                    # xcompmgr reads a root pixmap, not the solid X11 window background.
                    run(ROOT_SETTER, "-solid", "#2468ac")
                    if COMPOSITED_X11:
                        run("xrefresh")
                    desktop()
    finally:
        (RUNTIME / "agent.lock").unlink(missing_ok=True)
        RUNTIME.rmdir()


if __name__ == "__main__":
    BIN, OUT = map(Path, sys.argv[1:3])
    main()
