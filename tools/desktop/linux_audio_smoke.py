"""Exercise real X11 capture + playback monitor + MP4 in a private session.

Run with python3 tools/desktop/linux_audio_smoke.py target/debug/crisp after
building with --features linux-ffmpeg and libpulse-dev. No user's display,
Pulse server, recording devices, clipboard or preferences are inherited.
"""
from contextlib import ExitStack
import json
from pathlib import Path
import struct
import subprocess as sp
import sys
import tempfile
import time


def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=3)
        except sp.TimeoutExpired:
            child.kill()
            child.wait()


def until(condition):
    end = time.monotonic() + 5
    while not condition():
        if time.monotonic() > end:
            raise TimeoutError(condition)
        time.sleep(.04)


def smoke(root, stack):
    binary = Path(sys.argv[1]).resolve(strict=True)
    runtime = root / "run"
    for name in ("run", "run/pulse", "crisp", "config", "data"):
        (root / name).mkdir(mode=0o700)
    socket = runtime / "pulse/native"
    # A shadow executable would break the run if the encoder consulted PATH.
    (root / "ffmpeg").symlink_to("/bin/false")
    env = dict(PATH=f"{root}:/usr/bin:/bin", HOME=str(root), LANG="C.UTF-8", TMPDIR=str(root),
               XDG_RUNTIME_DIR=str(runtime), XDG_SESSION_TYPE="x11",
               XDG_CONFIG_HOME=str(root / "config"), PULSE_SERVER=f"unix:{socket}",
               CRISP_RUNTIME_DIR=str(root / "crisp"), CRISP_DATA_DIR=str(root / "data"))

    def run(*args, ok=True):
        p = sp.run(list(map(str, args)), cwd=root, env=env, capture_output=True, timeout=20)
        assert (p.returncode == 0) == ok, (args, p.returncode, p.stderr)
        return p.stdout

    def launch(*args, **kwargs):
        p = sp.Popen(list(map(str, args)), cwd=root, env=env, **kwargs)
        stack.callback(stop, p)
        return p

    def record(*args):
        return json.loads(run(binary, "record", *args))

    def sources():
        return run("pactl", "list", "short", "source-outputs").splitlines()

    log = stack.enter_context((root / "services.log").open("wb"))
    display = root / "display"
    with display.open("wb") as f:
        launch("Xvfb", "-noreset", "-displayfd", 1, "-screen", 0, "800x600x24",
               "-nolisten", "tcp", stdout=f, stderr=log)
    until(lambda: display.read_text().strip().isdigit())
    env["DISPLAY"] = ":" + display.read_text().strip()
    launch("pulseaudio", "-n", "--daemonize=no", "--disable-shm=true", "--exit-idle-time=-1",
           f"--load=module-native-protocol-unix socket={socket} auth-anonymous=true",
           "--load=module-null-sink sink_name=decoy rate=48000 channels=2", stderr=log)
    until(socket.is_socket)
    module = run("pactl", "load-module", "module-null-sink", "sink_name=screen",
                 "rate=48000", "channels=2").decode().strip()
    run("pactl", "set-default-sink", "screen")
    # The default recording device is intentionally silent and unrelated.
    run("pactl", "set-default-source", "decoy.monitor")
    monitor = next(row.split()[0] for row in run("pactl", "list", "short", "sources").splitlines()
                   if row.split()[1] == b"screen.monitor")
    run("xsetroot", "-solid", "red")
    run("/usr/bin/ffmpeg", "-v", "error", "-f", "lavfi", "-i",
        "sine=frequency=660:duration=40:sample_rate=48000", "-ac", 2, "marker.wav")
    launch("paplay", "--latency-msec=20", "-d", "screen", "marker.wav", stderr=log)
    # Pulse's null sink starts with up to two seconds of queued silence.
    time.sleep(2.25)
    player = run("pactl", "list", "short", "sink-inputs").split()[0].decode()
    run("pactl", "set-sink-input-volume", player, "100%", "0%")
    launch(binary, "agent", "--no-clipboard", stderr=log)
    until(lambda: sp.run([binary, "ping"], cwd=root, env=env, capture_output=True,
                         timeout=3).returncode == 0)
    assert not sources()
    movie = root / "movie.mp4"
    region = (15, 0, 0, 320, 240)
    assert record("start", "h264", movie, *region, "--audio", "--preview")["active"]
    assert [row.split()[1] for row in sources()] == [monitor]
    time.sleep(1)
    pause = record("pause")
    assert pause["paused"] and not sources()
    run("xsetroot", "-solid", "blue")
    run("pactl", "set-sink-input-volume", player, "0%", "100%")
    time.sleep(.5)
    resume = record("resume")
    assert not resume["paused"] and resume["duration_ms"] == pause["duration_ms"]
    time.sleep(.9)
    preview = record("stop")
    assert preview["capture_audio"] and not sources()
    start, end = 110, preview["duration_ms"] - 75
    collision = root / "existing.mp4"
    collision.write_bytes(b"preserve me")
    run(binary, "record", "export", "h264", collision, start, end, ok=False)
    assert collision.read_bytes() == b"preserve me"
    exported = record("export", "h264", movie, start, end)
    stamps = [t for t in preview["timestamps_ms"] if start <= t < end]
    duration = end - stamps[0]
    assert exported["duration_ms"] == duration

    def streams(path):
        return json.loads(run("ffprobe", "-v", "error", "-show_streams", "-of", "json", path))["streams"]

    video, audio = streams(movie)
    assert video["codec_name"] == "h264" and (video["width"], video["height"]) == (320, 240)
    assert audio["codec_name"] == "aac" and audio["channels"] == 2 and audio["sample_rate"] == "48000"
    assert all(abs(float(s["duration"]) * 1000 - duration) <= 2 for s in [video, audio])
    pts = json.loads(run("ffprobe", "-v", "error", "-select_streams", "v", "-show_entries",
                         "packet=pts_time,duration_time", "-of", "json", movie))["packets"]
    assert [round(float(p["pts_time"]) * 1000) for p in pts] == [t - stamps[0] for t in stamps]
    assert round(float(pts[-1]["duration_time"]) * 1000) == end - stamps[-1], pts[-1]
    decode = ("/usr/bin/ffmpeg", "-v", "error", "-i", movie)
    # Jammy ships FFmpeg 4.4. Preserve one decoded frame per video packet
    # there as well as on newer FFmpeg versions with per-stream fps_mode.
    modern = sp.run(["/usr/bin/ffmpeg", "-fps_mode", "passthrough", "-version"],
                    env=env, capture_output=True, timeout=5).returncode == 0
    sync = "-fps_mode" if modern else "-vsync"
    rgb = run(*decode, "-map", "0:v", "-vf", "scale=1:1", "-pix_fmt", "rgb24",
              sync, "passthrough", "-enc_time_base:v", "1:1000", "-f", "rawvideo", "-")
    samples = list(struct.iter_unpack("<hh", run(*decode, "-map", "0:a", "-f", "s16le", "-")))
    assert abs(len(samples) - duration * 48) <= 1024
    assert len(rgb) == 3 * len(stamps)
    boundary = pause["duration_ms"]
    for t, pixel in zip(stamps, struct.iter_unpack("BBB", rgb), strict=True):
        red, green, blue = pixel
        assert green < 35 and ((red > 220 and blue < 35) if t < boundary else
                               (blue > 220 and red < 35)), (t, boundary, pixel)
    # Check each 50 ms window, including the tail just before pause. A
    # recording with a valid AAC stream but silent gaps must also fail.
    for t in range(0, duration - 50, 50):
        block = samples[t * 48:(t + 50) * 48]
        left, right = (sum(abs(frame[c]) for frame in block) for c in (0, 1))
        assert max(left, right) > 500 * len(block), (t, left, right)
        if t + stamps[0] < boundary - 80:
            assert left > 5 * right, (t, left, right)
        if t + stamps[0] > boundary + 30:
            assert right > 5 * left, (t, left, right)
    print(f"Verified {duration} ms, {len(stamps)} H.264 frames, {len(samples)} AAC stereo samples")

    silent = root / "silent.mp4"
    assert record("start", "h264", silent, *region)["active"]
    time.sleep(.35)
    assert not sources()
    record("stop")
    assert [s["codec_name"] for s in streams(silent)] == ["h264"]
    lost = root / "lost.mp4"
    assert record("start", "h264", lost, *region, "--audio")["active"]
    assert [row.split()[1] for row in sources()] == [monitor]
    stream = sources()[0].split()[0].decode()
    run("pactl", "move-source-output", stream, "decoy.monitor", ok=False)
    assert [row.split()[1] for row in sources()] == [monitor]
    run("pactl", "unload-module", module)
    until(lambda: not record("status")["active"])
    assert not sources() and not lost.exists()
    run(binary, "shutdown")
    print("Verified trusted encoder, silent default, no overwrite, retry, reroute refusal and monitor loss")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="crisp-audio-", dir="/tmp") as directory, ExitStack() as cleanup:
        try:
            smoke(Path(directory), cleanup)
        except Exception:
            log = Path(directory) / "services.log"
            if log.exists():
                print(log.read_text(errors="replace")[-1600:], file=sys.stderr)
            raise
