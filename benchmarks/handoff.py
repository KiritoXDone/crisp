#!/usr/bin/env python3
"""Measure the release agent and its headless UI on macOS. No screen access."""

import argparse
import math
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import tempfile
import time


BINARY = Path(__file__).resolve().parents[1] / "target/release/crisp"
MIB = 1024 * 1024


def output(*args):
    return subprocess.check_output(args, text=True).strip()


def tree_memory(label, agent, expected):
    rows = [tuple(map(int, line.split())) for line in
            output("ps", "-axo", "pid=,ppid=,rss=").splitlines()]
    tree = {agent}
    while True:
        children = {pid for pid, parent, _ in rows if parent in tree}
        if children <= tree:
            break
        tree |= children
    if tree != expected:
        raise RuntimeError(f"unexpected {label} process tree {tree}")
    footprint = 0
    rss = 0
    for pid, _, kib in rows:
        if pid not in tree:
            continue
        report = output("footprint", "-p", str(pid), "-f", "bytes", "--noCategories")
        footprint += int(re.search(r"phys_footprint:\s+(\d+) B", report).group(1))
        rss += kib
        vm = output("vmmap", "-summary", str(pid))
        print(label, pid, next(line for line in vm.splitlines()
                               if line.startswith("Physical footprint:")))
    print(f"{label} tree {sorted(tree)} phys_footprint={footprint} bytes "
          f"({footprint / MIB:.4f} MiB) RSS={rss} KiB ({rss / 1024:.4f} MiB)")
    return footprint


def descriptor_count(pid):
    entries = output("lsof", "-nP", "-p", str(pid), "-Ff").splitlines()
    descriptors = {int(item[1:]) for item in entries
                   if item.startswith("f") and item[1:].isdigit()}
    if not descriptors:
        raise RuntimeError(f"no numeric descriptors for PID {pid}")
    return len(descriptors)


def settled_descriptors(agent, ui):
    # A just-finished CLI request can briefly leave an accepted socket open.
    # Require consecutive equal samples, with a bounded settling period.
    previous = None
    for delay in (0, 0.05, 0.1, 0.2, 0.4):
        time.sleep(delay)
        current = (descriptor_count(agent), descriptor_count(ui))
        if current == previous:
            return current
        previous = current
    raise RuntimeError("agent/UI descriptor counts did not stabilize")


def check_descriptors(first, final):
    for process, before, after in zip(("agent", "UI"), first, final):
        if after > before:
            raise RuntimeError(f"{process} open FDs grew after stabilization: {before} -> {after}")


def report(name, samples):
    p95 = sorted(samples)[math.ceil(0.95 * len(samples)) - 1]
    print(f"{name} n={len(samples)} median={median(samples) / 1e6:.6f} ms "
          f"p95={p95 / 1e6:.6f} ms max={max(samples) / 1e6:.6f} ms")
    return p95


def measure(runs, cooldown):
    print(output("sw_vers"))
    print(output("sysctl", "hw.model", "machdep.cpu.brand_string", "hw.ncpu", "hw.memsize"))
    print(output("rustc", "--version"))
    size = BINARY.stat().st_size
    print(f"{BINARY} release {size} bytes ({size / MIB:.4f} MiB)")
    with tempfile.TemporaryDirectory(prefix="crisp-bench-", dir="/tmp") as directory:
        env = dict(os.environ, CRISP_RUNTIME_DIR=directory)
        env.pop("CRISP_WARM_IDLE_MS", None)

        def request(command):
            reply = subprocess.check_output([BINARY, command], text=True, env=env,
                                            timeout=12)
            return {key: int(value) for key, value in
                    (item.split("=") for item in reply.split())}

        proc = subprocess.Popen([BINARY, "agent"], env=env)
        try:
            deadline = time.monotonic() + 5
            while not (Path(directory) / "agent.sock").exists():
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("agent failed to start")
                time.sleep(0.01)
            cold = request("status")
            if cold["agent_pid"] != proc.pid or cold["ui_pid"] or cold["leases"]:
                raise RuntimeError(cold)
            baseline = tree_memory("cold", proc.pid, {proc.pid})
            mapped, released = [], []
            # Include the first capture. No discarded warmup or outlier samples.
            for n in range(1, runs + 1):
                status = request("capture")
                if n == 1:
                    ui = status["ui_pid"]
                if (not ui or status["ui_pid"] != ui or status["leases"] or
                        status["mapped"] != n or status["released"] != n):
                    raise RuntimeError(status)
                if n == 1:
                    first_fds = settled_descriptors(proc.pid, ui)
                mapped.append(status["handoff_ns"])
                released.append(status["release_ns"])
            handoff = report("allocation to mapped", mapped)
            report("allocation to fully verified and released", released)
            print("final capture", status)
            final_fds = settled_descriptors(proc.pid, ui)
            print(f"agent/UI open FDs after 1 and {runs} captures: {first_fds} -> {final_fds}")
            check_descriptors(first_fds, final_fds)
            tree_memory("warm", proc.pid, {proc.pid, ui})
            if cooldown:
                time.sleep(60)
                print("after cooldown", request("status"))
                after = tree_memory("cooled", proc.pid, {proc.pid})
                print(f"growth={(after - baseline) / MIB:.4f} MiB")
            if size > 8 * MIB or baseline > 12 * MIB or handoff > 8_000_000:
                raise RuntimeError("Phase 0 Task 1 budget exceeded")
        finally:
            if proc.poll() is None:
                try:
                    request("shutdown")
                    proc.wait(timeout=3)
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=100)
    parser.add_argument("--cooldown", action="store_true", help="also wait 60 s and remeasure")
    options = parser.parse_args()
    if options.runs < 20:
        parser.error("use at least 20 captures")
    measure(options.runs, options.cooldown)
