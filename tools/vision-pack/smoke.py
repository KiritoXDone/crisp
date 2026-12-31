"""Exercise a packaged Crisp and its exact engine offline, with isolated data."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
import time


HERE = Path(__file__).resolve().parent


def exercise(binary, engine, root, cache):
    runtime = root / "ipc"
    runtime.mkdir(mode=0o700)
    data = root / "app data"
    env = {k: v for k, v in os.environ.items() if not k.startswith("CRISP_")}
    env.update(CRISP_RUNTIME_DIR=str(runtime), CRISP_DATA_DIR=str(data), CRISP_NO_CLIPBOARD="1")
    if cache is not None and not sys.platform.startswith("linux"):
        # Exercise the managed OCR model even when system OCR is available.
        env["CRISP_OCR_PACK_DIR"] = str(data / "packs" / "ppocr")

    def run(*args, check=True):
        return subprocess.run([binary, *args], env=env, timeout=60, capture_output=True,
                              check=check, text=True, encoding="utf-8", errors="replace")

    def query(*args):
        return json.loads(run(*args).stdout)

    def decline_install(answers, *args):
        import pty

        master, slave = pty.openpty()
        try:
            os.write(master, answers)
            result = subprocess.run([binary, *args], stdin=slave, stdout=slave,
                                    stderr=slave, env=env, timeout=20)
            assert result.returncode, result
            assert not list((data / "packs").iterdir())
            return os.read(master, 4096)
        finally:
            os.close(master)
            os.close(slave)

    if os.name == "posix":
        # Redirect both registration locations. Never touch a developer's
        # real login items when running this test outside CI.
        home = root / "isolated home"
        home.mkdir()
        env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"))
        env.pop("APPDIR", None)
        assert run("autostart", "status").stdout.strip() == "disabled"
        for action in ("enable", "enable", "status"):
            assert run("autostart", action).stdout.strip() == "enabled"
        if sys.platform == "darwin":
            item = home / "Library/LaunchAgents/com.kiritoxdone.crisp.login.plist"
            launch = plistlib.loads(item.read_bytes())
            assert launch["RunAtLoad"] and launch["LimitLoadToSessionType"] == "Aqua"
            assert launch["ProgramArguments"] == [str(binary), "--autostart"]
        else:
            item = home / ".config/autostart/crisp.desktop"
            assert '" --autostart\n' in item.read_text(encoding="utf-8")
        for action in ("disable", "disable", "status"):
            assert run("autostart", action).stdout.strip() == "disabled"
        assert not item.exists()

    status = query("models", "status")
    assert status == {"can_install": True, "ocr": "Unsupported", "translate": "Unsupported",
                      "en-zh": "Unsupported", "zh-en": "Unsupported"}, status

    # Check the release pin even without downloading weights. A matched
    # executable must start and reject the invalid cache before activation.
    invalid = root / "empty cache"
    invalid.mkdir()
    shutil.copyfile(engine, invalid / engine.name)
    result = run("models", "install", "ocr", "--from", invalid, check=False)
    assert result.returncode and "model setup failed" in result.stderr, result
    assert not list((data / "packs").iterdir())
    if os.name == "posix":
        assert data.stat().st_mode & 0o777 == 0o700

    agent = subprocess.Popen([binary, "--autostart"], env=env)
    try:
        for _ in range(200):
            if agent.poll() is not None:
                raise RuntimeError("login process exited before accepting requests")
            if run("ping", check=False).returncode == 0:
                break
            time.sleep(0.05)
        else:
            raise RuntimeError("login process did not become ready")
        run("--autostart")
        state = run("status").stdout.split()
        assert f"agent_pid={agent.pid}" in state and "ui_pid=0" in state, state
        qr = HERE.parents[1] / "crates" / "crisp" / "tests" / "qr.png"
        codes = query("qr", qr)["qrs"]
        assert len(codes) == 1 and codes[0]["summary"] == "Wi-Fi Guest", codes
        assert query("capture", "--file", qr, "--action", "qr")["qrs"] == codes
        if sys.platform.startswith("linux"):
            sample = HERE / "bilingual.png"
            result = run("ocr", sample, check=False)
            assert result.returncode and "models install ocr" in result.stderr, result
            # A blank answer in a real terminal cancels without downloading.
            assert b"PP-OCRv5" in decline_install(b"\n", "ocr", sample)
        if sys.platform == "darwin" and cache is None:
            # Apple Vision can recognize the fixture without either pack.
            spans = query("ocr", HERE / "bilingual.png")["spans"]
            assert any("train" in span["text"].lower() for span in spans), spans
            assert not list((data / "packs").iterdir())

        # Neither changing services nor using an unavailable offline provider
        # authorizes a download. This test never sends anything to Bilibili.
        status = query("translate", "status")
        assert status["config"]["provider"] == "auto" and status["needs_choice"]
        assert status["providers"]["bilibili"] == "NeedsUserGesture"
        if sys.platform.startswith("linux"):
            # First choose Always offline, then decline its separate download.
            args = ("translate", "zh", "The train will arrive tomorrow.")
            transcript = decline_install(b"2\n\n", *args)
            assert b"Bergamot" in transcript and b"35.0 MiB" in transcript, transcript
            status = query("translate", "status")
            assert status["config"]["provider"] == "auto" and not status["needs_choice"]
            assert b"Bilibili" not in decline_install(b"\n", *args)
            result = run(*args, check=False)
            assert result.returncode and "crisp models install en-zh" in result.stderr, result
            assert not list((data / "packs").iterdir())
        for provider in ("bilibili", "firefox", "bergamot"):
            query("translate", "config", "--provider", provider)
            status = query("translate", "status")
            assert status["config"]["provider"] == provider and not status["http_probe"]
            assert not status["needs_choice"]
            if provider == "bilibili":
                assert status["providers"][provider] == "Available"
            else:
                assert status["providers"][provider] == "Unsupported"
                assert run("translate", "zh", "The train leaves at noon.", check=False).returncode
        query("translate", "config", "--reset")
        assert not list((data / "packs").iterdir())

        if cache is not None:
            query("translate", "config", "--provider", "bilibili")
            status = query("models", "install", "ocr", "--from", cache)
            assert status["ocr"] == "Available" and status["translate"] == "Unsupported", status
            assert query("translate", "status")["config"]["provider"] == "bilibili"
            spans = query("ocr", HERE / "bilingual.png")["spans"]
            assert [b["text"] for b in spans] == [
                "The train will arrive tomorrow.", "截图识别与离线翻译", "Crisp OCR 2026"
            ], spans
            # Use one direction before installing the other. No network
            # fallback, no second direction, and no change of provider.
            status = query("models", "install", "en-zh", "--from", cache)
            assert status["en-zh"] == "Available" and status["zh-en"] == "Unsupported", status
            assert status["translate"] == "NeedsUserGesture", status
            managed = data / "packs" / "bergamot" / "models"
            assert not (data / "packs" / "marian").exists()
            assert not list(managed.rglob("*.gz"))
            first = managed / "en-zh" / "model.enzh.intgemm.alphas.bin"
            first_stat = first.stat()
            assert query("translate", "status")["bergamot_directions"] == {
                "en-zh": "Available", "zh-en": "Unsupported",
            }
            assert query("translate", "status")["providers"]["bergamot"] == "Available"
            assert not (managed / "zh-en").exists()
            batch = subprocess.run(
                [managed.parent / ("engine.exe" if os.name == "nt" else "engine")], input=json.dumps({
                    "source": "en", "target": "zh", "models_dir": str(managed),
                    "text": ["The train will arrive tomorrow.",
                             "Save [[CRISP_0]] to the clipboard.",
                             "Read [[CRISP_0]] before continuing."],
                }), check=True, capture_output=True, timeout=30, text=True, encoding="utf-8",
            )
            rows = json.loads(batch.stdout)["translated"]
            assert len(rows) == 3 and "火车" in rows[0], rows
            assert all(s.count("[[CRISP_0]]") == 1 for s in rows[1:]), rows
            assert "火车" in query("translate", "--provider", "bergamot", "zh",
                                  "The train will arrive at the station tomorrow morning.")["markdown"]
            missing = run("translate", "--provider", "bergamot", "en", "明天早上我会去公园散步。", check=False)
            assert missing.returncode and "crisp models install zh-en" in missing.stderr, missing
            # A damaged archive must not publish a partial second direction.
            broken = invalid / "zh-en" / "model.zhen.intgemm.alphas.bin.gz"
            broken.parent.mkdir()
            broken.write_bytes(b"corrupt gzip")
            assert run("models", "install", "zh-en", "--from", invalid, check=False).returncode
            assert not (managed / "zh-en").exists()
            assert query("models", "status")["en-zh"] == "Available"
            for kind in ("translate", "all", "zh-en"):
                status = query("models", "install", kind, "--from", cache)
                assert status["ocr"] == status["translate"] == "Available", status
                assert status["en-zh"] == status["zh-en"] == "Available"
                assert first.stat().st_mtime_ns == first_stat.st_mtime_ns
                assert query("translate", "status")["config"]["provider"] == "bilibili"
            query("translate", "config", "--reset")
            assert query("translate", "status")["config"]["provider"] == "auto"
            for target, text, part in [
                ("en", "明天早上我会去公园散步。", "park"),
                ("zh", "The train will arrive at the station tomorrow morning.", "火车"),
                ("en", "截图识别与离线翻译", "Screenshot recognition"),
                ("zh", "Read /tmp/manual.pdf before restarting.", "/tmp/manual.pdf"),
            ]:
                answer = query("translate", "--provider", "bergamot", target, text)
                assert part in answer["blocks"][0]["translated"], answer
            for provider in ("firefox", "marian"):
                answer = query("translate", "--provider", provider, "zh", "The train will arrive tomorrow.")
                assert "火车" in answer["blocks"][0]["translated"], answer
            # A valid size alone cannot authorize inference with modified weights.
            vocab = managed / "en-zh" / "trgvocab.enzh.spm"
            original = vocab.read_bytes()
            vocab.write_bytes(bytes(len(original)))
            assert run("translate", "--provider", "bergamot", "zh", "Hello.", check=False).returncode
            vocab.write_bytes(original)
            # A partial pack must not be advertised in Settings.
            (data / "packs" / "ppocr" / "models" / "paddle" / "dict.txt").unlink()
            assert query("models", "status")["ocr"] == "Unsupported"
            vocab.unlink()
            status = query("models", "status")
            assert status["en-zh"] == "Unsupported" and status["zh-en"] == "Available"
            assert run("models", "install", "en-zh", "--from", cache, check=False).returncode
        run("shutdown")
        assert agent.wait(timeout=15) == 0
        if cache is not None:
            # Text-only translation can be installed with no OCR assets.
            env["CRISP_DATA_DIR"] = str(root / "translation only")
            env.pop("CRISP_OCR_PACK_DIR", None)
            status = query("models", "install", "translate", "--from", cache)
            assert status["ocr"] == "Unsupported" and status["translate"] == "Available", status
    finally:
        if agent.poll() is None:
            agent.kill()
            agent.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("crisp", type=Path)
    parser.add_argument("engine", type=Path)
    parser.add_argument("--cache", type=Path, help="also test real models from this offline cache")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir=None if os.name == "nt" else "/tmp") as root:
        exercise(args.crisp.resolve(), args.engine.resolve(), Path(root),
                 args.cache.resolve() if args.cache else None)
    print("Packaged login, QR and local model checks passed")


if __name__ == "__main__":
    main()
