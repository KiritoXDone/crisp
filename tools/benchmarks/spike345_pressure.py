#!/usr/bin/env python3
"""Exercise signed managed cold starts and pressure exits in a private runtime."""
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

from handoff import tree_memory
from spike345_macos import APP, BIN


def main():
    subprocess.run(["codesign", "--verify", "--strict", APP], check=True)
    with tempfile.TemporaryDirectory(prefix="crisp-pressure-", dir="/tmp") as directory:
        env = dict(os.environ, CRISP_RUNTIME_DIR=directory)
        env.pop("CRISP_WARM_IDLE_MS", None)

        def request(command):
            reply = subprocess.check_output([BIN, command], env=env, timeout=10, text=True)
            return dict((k, int(v)) for k, v in (item.split("=") for item in reply.split()))

        agent = subprocess.Popen([BIN, "agent"], env=env)
        try:
            deadline = time.monotonic() + 5
            while not (Path(directory) / "agent.sock").exists():
                if agent.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("signed agent failed to start")
                time.sleep(0.01)
            times = []
            seen = set()
            tree_memory("cold", agent.pid, {agent.pid})
            for n in range(1, 101):
                warm = request("capture")
                if (warm["agent_pid"] != agent.pid or not warm["ui_pid"]
                        or warm["ui_pid"] in seen or warm["leases"] or warm["released"] != n):
                    raise RuntimeError(warm)
                seen.add(warm["ui_pid"])
                if n == 100:
                    tree_memory("warm", agent.pid, {agent.pid, warm["ui_pid"]})
                start = time.monotonic_ns()
                cold = request("pressure")
                times.append((time.monotonic_ns() - start) / 1e6)
                if (cold["leases"] or cold["ui_pid"] or cold["clean_exits"] != n
                        or cold["failed_exits"]):
                    raise RuntimeError(cold)
            tree_memory("evicted", agent.pid, {agent.pid})
            print(f"pressure exits={len(seen)} median={statistics.median(times):.6f}ms "
                  f"p95={sorted(times)[94]:.6f}ms max={max(times):.6f}ms")
            if max(times) > 2000:
                raise RuntimeError("pressure eviction exceeded two seconds")
        finally:
            if agent.poll() is None:
                try:
                    request("shutdown")
                    agent.wait(timeout=5)
                finally:
                    if agent.poll() is None:
                        agent.kill()
                        agent.wait()


if __name__ == "__main__":
    main()
