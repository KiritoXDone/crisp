#!/usr/bin/env python3
"""Exercise two packaged Crisp agents without accessing either system clipboard.

    python3 tools/sync/verify_peer.py target/debug/crisp
    python3 tools/sync/verify_peer.py target/debug/crisp \
        --host-ip 192.168.64.1 --peer-ip 192.168.64.2 \
        --peer-bin /tmp/crisp/target/debug/crisp -- \
        limactl shell --workdir=/tmp crispqa

Run on a Mac with Swift available. The optional command after -- must launch
Python 3 on a trusted, isolated VM (e.g. the Lima prefix above or ssh user@vm).
Only the test helper is sent via the control channel. Both agents use fresh
profiles, bind explicit addresses and report their own SAS over that channel.
Discovery is off. The bytes are transferred exclusively by Crisp sync.
"""

import argparse
import contextlib
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import select
import shlex
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib


def require(value, message):
    if not value:
        raise RuntimeError(message)


def private_ip(value):
    ip = ipaddress.IPv4Address(value)
    if value != "127.0.0.1" and not any(
        ip in ipaddress.ip_network(cidr)
        for cidr in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")
    ):
        raise ValueError("expected a private LAN address or 127.0.0.1")
    return str(ip)


def wait_for(check, description):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.08)
    raise TimeoutError(description)


class Agent:
    def __init__(self, binary, root, ip, board=None):
        self.binary = str(Path(binary).resolve(strict=True))
        self.root = Path(root)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("CRISP_")}
        self.env.update(CRISP_RUNTIME_DIR=root, CRISP_SYNC_BIND_ADDRS=ip + ":0",
                        CRISP_SYNC_TAILSCALE="0", CRISP_SYNC_DISCOVERY="0")
        args = [self.binary, "agent"]
        if board is not None:
            require(board.strip(), "missing private pasteboard")
            self.env["CRISP_PASTEBOARD_NAME"] = board
        else:
            args.append("--no-clipboard")
        self.process = subprocess.Popen(args, env=self.env, stdin=subprocess.DEVNULL,
                                        stdout=subprocess.DEVNULL)

    def call(self, *args, check=True):
        return subprocess.run([self.binary, *args], env=self.env, check=check,
                              stderr=None if check else subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stdin=subprocess.DEVNULL, timeout=35)

    def read(self, *args):
        return json.loads(self.call(*args).stdout)

    def start(self):
        def ready():
            require(self.process.poll() is None, "isolated agent exited")
            return self.call("ping", check=False).returncode == 0

        wait_for(ready, "agent launch")
        status = self.read("sync", "enable")["Status"]
        require(status["enabled"] and status["paired_count"] == 0, "not a clean sync session")
        self.address, = status["listen_addrs"]
        self.id = status["device_id_hex"]

    def confirm(self, prompt, peer):
        require(prompt["peer_id_hex"] == peer, "unexpected peer identity")
        self.call("sync", "confirm", prompt["challenge_id"], "yes")
        saved, = self.read("sync", "peers")["Peers"]
        require(saved["paired"] and saved["device_id_hex"] == peer, "peer not pinned")

    def close_pair(self, peer):
        self.call("sync", "unpair", peer)
        require(not self.read("sync", "peers")["Peers"], "unpair failed")
        self.call("sync", "disable")
        status = self.read("sync", "status")["Status"]
        require(not status["enabled"] and not status["listen_addrs"], "sync still active")
        ip, port = self.address.split(":")
        with socket.socket() as client:
            client.settimeout(1)
            require(client.connect_ex((ip, int(port))) != 0, "TCP listener survived disable")

    def image_digest(self):
        blob, = (self.root / "data" / "blobs").iterdir()
        data = blob.read_bytes()
        require(data.startswith(b"\x89PNG\r\n\x1a\n") and len(data) > 1024 * 1024,
                "expected one full-sized PNG")
        return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


@contextlib.contextmanager
def running(binary, ip, board=None):
    with tempfile.TemporaryDirectory(dir=None if os.name == "nt" else "/tmp") as root:
        agent = Agent(binary, root, ip, board)
        try:
            agent.start()
            yield agent
        finally:
            if agent.process.poll() is None:
                try:
                    agent.call("shutdown", check=False)
                    agent.process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    agent.process.kill()
                    agent.process.wait()


def receive():
    config = json.loads(input())
    with running(config["binary"], private_ip(config["ip"])) as agent:
        print(json.dumps({"id": agent.id, "address": agent.address}), flush=True)
        prompt = agent.read("sync", "accept")["SasPrompt"]
        print(json.dumps(prompt["sas"]), flush=True)
        require(json.loads(input()) == prompt["sas"], "SAS mismatch")
        agent.confirm(prompt, config["sender"])
        print(json.dumps("confirmed"), flush=True)

        def received():
            result = agent.read("clip", "list")
            return result if result["total_events"] else None

        result = wait_for(received, "remote clipboard event")
        hit, = result["hits"]
        fmt = {"darwin": "public.png", "win32": "PNG"}.get(sys.platform, "image/png")
        require(result["total_events"] == 1 and hit["origin"] == "Remote"
                and hit["has_image"] and hit["format_names"] == [fmt],
                "expected one remote PNG and no projected path or saved-only image")
        print(json.dumps(agent.image_digest()), flush=True)
        require(json.loads(input()) == "finish", "host did not verify the payload")
        require(agent.read("clip", "list")["total_events"] == 1, "duplicate event")
        agent.close_pair(config["sender"])


@contextlib.contextmanager
def private_board():
    script = """
import AppKit
let board = NSPasteboard(name: .init(UUID().uuidString))
print(board.name.rawValue)
fflush(stdout)
_ = readLine()
board.releaseGlobally()
"""
    with subprocess.Popen(["/usr/bin/swift", "-e", script], text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as owner:
        name = owner.stdout.readline().strip()
        require(name, "cannot create a private pasteboard")
        yield name


def png(width, height):
    def chunk(kind, payload):
        return (struct.pack(">I", len(payload)) + kind + payload
                + struct.pack(">I", zlib.crc32(kind + payload)))

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    rows = b"".join(b"\0" + os.urandom(3 * width) for _ in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def verify(args, prefix):
    command = ["python3", "-u", "-c", Path(__file__).read_text(), "--receive"]
    if prefix and Path(prefix[0]).name == "ssh":
        command = [shlex.join(command)]
    with private_board() as board, running(args.binary, args.host_ip, board) as host, \
            subprocess.Popen(prefix + command, text=True, stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE) as process:
        def send(data):
            print(json.dumps(data), file=process.stdin, flush=True)

        def read():
            if not select.select([process.stdout], [], [], 40)[0]:
                raise TimeoutError("guest response")
            line = process.stdout.readline()
            require(line, "receiver terminated early")
            return json.loads(line)

        send({"binary": args.peer_bin or args.binary, "ip": args.peer_ip, "sender": host.id})
        peer = read()
        address = peer["address"]
        require(address.split(":")[0] == args.peer_ip, "unexpected receiving interface")
        prompt = host.read("sync", "pair", address)["SasPrompt"]
        sas = read()
        require(len(sas) == 6 and sas.isdigit() and sas == prompt["sas"], "SAS mismatch")
        require(prompt["peer_id_hex"] == peer["id"], "unexpected receiver identity")
        send(sas)
        host.confirm(prompt, peer["id"])
        require(read() == "confirmed", "guest did not accept")
        probe = host.read("sync", "probe", peer["id"])["ProbeResult"]
        require(probe["selected_address"] == address, "unreachable paired route")
        for action, size in (("save", (8, 8)), ("path", (768, 640))):
            source = host.root / (action + ".png")
            source.write_bytes(png(*size))
            host.call("capture", "--file", str(source), "--action", action)
        digest = read()
        require(digest == host.image_digest(), "remote PNG differs from sender's export")
        require(host.read("clip", "list")["total_events"] == 2, "unexpected echo")
        send("finish")
        host.close_pair(peer["id"])
        require(process.wait(timeout=25) == 0, "receiver cleanup failed")
        print(f"PASS {host.address} -> {address}, matched SAS and pinned IDs, "
              f"{digest['bytes']} PNG bytes verified, unpaired, listeners closed")


def main():
    if sys.argv[1:] == ["--receive"]:
        return receive()
    argv = sys.argv[1:]
    separator = argv.index("--") if "--" in argv else len(argv)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    parser.add_argument("--host-ip", type=private_ip, default="127.0.0.1")
    parser.add_argument("--peer-ip", type=private_ip, default="127.0.0.1")
    parser.add_argument("--peer-bin")
    args = parser.parse_args(argv[:separator])
    prefix = argv[separator + 1:]
    if prefix:
        if "127.0.0.1" in (args.host_ip, args.peer_ip) or not args.peer_bin:
            parser.error("provide private --host-ip, --peer-ip, and --peer-bin for VM testing")
    elif args.host_ip != "127.0.0.1" or args.peer_ip != "127.0.0.1":
        parser.error("local runs require loopback")
    verify(args, prefix)


if __name__ == "__main__":
    main()
