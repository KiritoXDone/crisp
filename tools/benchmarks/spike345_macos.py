#!/usr/bin/env python3
"""Exercise real signed AppKit panels using a synthetic 5K source. No TCC prompts."""
import argparse
import math
import os
from pathlib import Path
import queue
import re
import select
import statistics
import subprocess
import threading
import time

ROOT = Path(__file__).resolve().parents[2]
APP = ROOT / "target/release/Crisp.app"
BIN = APP / "Contents/MacOS/crisp"
MIB = 1024**2


def output(*args):
    return subprocess.check_output(args, text=True, timeout=15).strip()


def memory(pid, phase, active):
    # This probe runs the signed UI by itself. Do not silently omit helpers.
    rows = [tuple(map(int, line.split())) for line in
            output("ps", "-axo", "pid=,ppid=,rss=").splitlines()]
    if any(parent == pid for _, parent, _ in rows):
        raise RuntimeError("unexpected process under standalone UI")
    rss = next(rss for child, _, rss in rows if child == pid)
    report = output("footprint", "-p", str(pid), "-f", "bytes", "--noCategories")
    physical, peak = (int(re.search(rf"{name}:\s+(\d+) B", report)[1])
                      for name in ("phys_footprint", "phys_footprint_peak"))
    vm = output("vmmap", "-summary", str(pid))
    surface = next((line for line in vm.splitlines() if line.startswith("IOSurface")), "")
    print(f"{phase} tree=[{pid}] footprint={physical/MIB:.4f} MiB "
          f"RSS={rss/1024:.4f} MiB peak={peak/MIB:.4f} MiB {surface or 'no IOSurface'}")
    if active != bool(surface):
        raise RuntimeError(f"unexpected IOSurface state in {phase}")
    return physical, peak


def probe(cycles, measure, monitor):
    proc = subprocess.Popen([BIN, "ui"], env=dict(os.environ, CRISP_OVERLAY="probe"),
                            text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    lines = queue.Queue()

    def read_output():
        for line in proc.stdout:
            lines.put(line.strip())

    threading.Thread(target=read_output, daemon=True).start()

    def get(prefix):
        line = lines.get(timeout=6)
        if not line.startswith(prefix):
            raise RuntimeError(line)
        return line

    def request(command, prefix):
        proc.stdin.write(command + "\n")
        proc.stdin.flush()
        return get(prefix)

    def validate(line, visible):
        record = dict(item.split("=") for item in line.split()[1:])
        if (record["accessory"] != "true" or record["panel"] != str(visible).lower()
                or int(record["front"]) == proc.pid
                or (not visible and record["encoding"] != "None")):
            raise RuntimeError(line)
        return record

    try:
        capabilities = get("capture=")
        ready = get("ready")
        validate(ready, False)
        if (not select.select([monitor.stdout], [], [], 5)[0]
                or monitor.stdout.readline().strip() != f"observed {proc.pid}"):
            raise RuntimeError(f"observer missed signed PID {proc.pid}")
        if measure:
            print(capabilities, ready, sep="\n")
            idle, _ = memory(proc.pid, "initial", False)
        warm = []
        for n in range(1, cycles + 1):
            timed = time.monotonic_ns()
            request("p3" if n % 2 else "open", "opening")
            deadline = time.monotonic() + 3
            while True:
                status = request("status", "status")
                if "panel=true" in status and "encoding=Some(" in status:
                    break
                if time.monotonic() > deadline:
                    raise RuntimeError(status)
                time.sleep(0.005)
            warm.append((time.monotonic_ns() - timed) / 1e6)
            fields = validate(status, True)
            expected = "Some(DisplayP3)" if n % 2 else "Some(Srgb)"
            if (fields["width"], fields["height"], fields["encoding"]) != ("5120", "2880", expected):
                raise RuntimeError(status)
            sample = measure and n in (1, 5, cycles)
            if sample:
                print(status)
                memory(proc.pid, f"active-{n}", True)
            validate(request("close", "closed"), False)
            if sample:
                time.sleep(0.1)
                closed, peak = memory(proc.pid, f"closed-{n}", False)
                if peak > 320 * MIB:
                    raise RuntimeError("standalone peak over budget")
        if measure:
            print(f"fixture open through confirmed layer n={cycles} "
                  f"median={statistics.median(warm):.6f}ms "
                  f"p95={sorted(warm)[math.ceil(0.95*cycles)-1]:.6f}ms "
                  f"post-close growth={(closed-idle)/MIB:.4f} MiB")
        proc.stdin.write("quit\n")
        proc.stdin.flush()
        if proc.wait(timeout=4):
            raise RuntimeError("signed probe failed")
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cycles", type=int, default=5)
    parser.add_argument("--launches", type=int, default=1)
    args = parser.parse_args()
    if min(args.cycles, args.launches) <= 0:
        parser.error("positive counts required")
    print(output("sw_vers"))
    print(output("sysctl", "hw.model", "machdep.cpu.brand_string", "hw.ncpu", "hw.memsize"))
    subprocess.run(["codesign", "--verify", "--strict", APP], check=True)
    watcher = ROOT / "target/release/spike345_focus"
    subprocess.run(["swiftc", ROOT / "tools/benchmarks/spike345_focus.swift", "-o", watcher], check=True)
    monitor = subprocess.Popen([watcher, BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    try:
        if monitor.stdout.readline().strip() != "watching":
            raise RuntimeError("observer failed")
        for _ in range(args.launches - 1):
            probe(1, False, monitor)
        probe(args.cycles, True, monitor)
    finally:
        result = monitor.communicate("done\n", timeout=5)[0].strip()
        print(f"launches={args.launches} {result}")
    if result != f"seen={args.launches} activations=0 regular_policy=0":
        raise RuntimeError("activation, Dock policy or observer coverage failure")


if __name__ == "__main__":
    main()
