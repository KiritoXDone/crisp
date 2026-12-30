#!/usr/bin/env python3
"""Check Crisp's source manifests and release notes before tagging (Python 3.9+)."""

import argparse
import json
import plistlib
import re
import subprocess
import sys
from pathlib import Path
from xml.etree import ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]
# Match the tag grammar in .github/workflows/release.yml.
NUMBER = r"(?:0|[1-9][0-9]*)"
IDENT = rf"(?:{NUMBER}|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*)"
VERSION = re.compile(rf"({NUMBER}\.{NUMBER}\.{NUMBER})(?:-{IDENT}(?:\.{IDENT})*)?")


def literal(text, prefix, label, *, quoted=True):
    """Read one simple template value without executing Ruby or loading YAML."""
    matches = re.findall(rf"^{prefix}([^\s#]+)[ \t]*(?:#.*)?$", text, re.MULTILINE)
    if len(matches) != 1:
        raise ValueError(f"expected exactly one {label}, found {len(matches)}")
    value = matches[0]
    if len(value) >= 2 and value[0] in "'\"" and value[-1] == value[0]:
        return value[1:-1]
    if quoted:
        raise ValueError(f"expected a quoted {label}")
    return value


def workspace_version(path):
    text = path.read_text(encoding="utf-8")
    if sys.version_info >= (3, 11):
        import tomllib

        try:
            return tomllib.loads(text)["workspace"]["package"]["version"]
        except (KeyError, TypeError, ValueError) as error:
            raise ValueError(f"Cargo.toml workspace.package.version: {error}") from error

    # macOS ships Python versions without tomllib. Only read the quoted version
    # in this table, ignoring dependency versions and version.workspace.
    tables = re.findall(
        r"(?ms)^[ \t]*\[workspace\.package\][ \t]*(?:#[^\n]*)?\n(.*?)(?=^[ \t]*\[|\Z)", text
    )
    if len(tables) != 1:
        raise ValueError("expected one Cargo.toml [workspace.package] table")
    return literal(tables[0], r"[ \t]*version[ \t]*=[ \t]*", "Cargo.toml workspace.package.version")


def expect(label, actual, expected):
    if actual != expected:
        raise ValueError(f"{label} is {actual!r}, expected {expected!r}")


def xml_root(path, name):
    try:
        root = ET.parse(path).getroot()
    except (ET.ParseError, LookupError) as error:
        raise ValueError(f"{path.name}: {error}") from error
    expect(f"{path.name} root", root.tag.rsplit("}", 1)[-1], name)
    return root


def invalid_constant(value):
    # json.loads otherwise accepts NaN and Infinity outside the JSON grammar.
    raise ValueError(f"invalid JSON constant {value}")


def json_object(path):
    try:
        data = json.loads(path.read_text(encoding="utf-8"), parse_constant=invalid_constant)
    except ValueError as error:
        raise ValueError(f"{path.name}: {error}") from error
    if not isinstance(data, dict):
        raise ValueError(f"{path.name} must contain a JSON object")
    return data


def check_manifests(packaging, version, core):
    mac = packaging / "macos"
    windows = packaging / "windows"
    linux = packaging / "linux"

    plist = mac / "Info.plist"
    xml_root(plist, "plist")
    try:
        info = plistlib.loads(plist.read_bytes())
    except (plistlib.InvalidFileException, ValueError) as error:
        raise ValueError(f"Info.plist: {error}") from error
    if not isinstance(info, dict):
        raise ValueError("Info.plist must contain a dictionary")
    for key in ("CFBundleShortVersionString", "CFBundleVersion"):
        expect(f"Info.plist {key}", info.get(key), core)

    manifest = xml_root(windows / "crisp.exe.manifest", "assembly")
    identity = manifest.find("{urn:schemas-microsoft-com:asm.v1}assemblyIdentity")
    if identity is None:
        raise ValueError("crisp.exe.manifest is missing assemblyIdentity")
    expect("crisp.exe.manifest assemblyIdentity version", identity.get("version"), core + ".0")
    # The same manifest is embedded in both the x64 and ARM64 binaries.
    expect("crisp.exe.manifest processorArchitecture", identity.get("processorArchitecture"), "*")

    scoop = json_object(windows / "scoop/crisp.json")
    expect("Scoop version", scoop.get("version"), version)
    winget = (windows / "winget/KiritoXDone.Crisp.yaml").read_text(encoding="utf-8")
    winget_version = literal(winget, r"PackageVersion:[ \t]+", "winget PackageVersion", quoted=False)
    expect("winget PackageVersion", winget_version, version)

    # Both Windows templates repeat the version in x86_64 and arm64 download URLs.
    urls = {
        "64bit": f"https://github.com/KiritoXDone/crisp/releases/download/v{version}/crisp-windows-x86_64.zip",
        "arm64": f"https://github.com/KiritoXDone/crisp/releases/download/v{version}/crisp-windows-arm64.zip",
    }
    for arch, url in urls.items():
        try:
            scoop_url = scoop["architecture"][arch]["url"]
        except (KeyError, TypeError) as error:
            raise ValueError(f"missing Scoop architecture.{arch}.url") from error
        expect(f"Scoop {arch} download URL", scoop_url, url)
    installers = re.findall(r"^[ \t]*InstallerUrl:[ \t]+([^\s#]+)[ \t]*(?:#.*)?$", winget, re.MULTILINE)
    installers = [
        v[1:-1] if len(v) >= 2 and v[0] in "'\"" and v[-1] == v[0] else v
        for v in installers
    ]
    expect("winget InstallerUrl list", sorted(installers), sorted(urls.values()))

    cask = (mac / "homebrew/crisp.rb").read_text(encoding="utf-8")
    cask_version = literal(cask, r"[ \t]*version[ \t]+", "Homebrew cask version")
    expect("Homebrew cask version", cask_version, version)

    xml_root(linux / "crisp.svg", "svg")
    meta = xml_root(linux / "io.github.kiritoxdone.Crisp.metainfo.xml", "component")
    # AppStream lists the latest release first. Older entries are historical.
    latest = meta.find(".//{*}release")
    if latest is not None:
        expect("AppStream latest release version", latest.get("version"), version)


def verify(root, tag=None):
    version = workspace_version(root / "Cargo.toml")
    match = VERSION.fullmatch(version) if isinstance(version, str) else None
    if not match:
        raise ValueError(f"invalid Cargo.toml workspace.package.version {version!r}")
    if tag is not None:
        expect("release tag", tag, f"v{version}")

    package = root / "release"
    check_manifests(package, version, match[1])
    json_object(root / "tools/vscode/package.json")
    for name in ("LICENSE", "README.md", "README.zh-CN.md",
                 "release/macos/AppIcon.icns", "release/windows/crisp.ico",
                 "release/linux/crisp.svg", "release/linux/crisp.png"):
        path = root / name
        if not path.is_file() or not path.stat().st_size:
            raise ValueError(f"missing or empty {name}")

    notes = (root / "CHANGELOG.md").read_text(encoding="utf-8")
    if not re.search(rf"^## \[{re.escape(version)}\](?:[ \t]+- .+)?[ \t]*$", notes, re.MULTILINE):
        raise ValueError(f"CHANGELOG.md needs a '## [{version}]' entry")

    scripts = sorted(package.glob("*/*.sh"))
    if not scripts:
        raise ValueError("no release/*/*.sh scripts found")
    for script in scripts:
        result = subprocess.run(["bash", "-n", str(script)], stderr=subprocess.PIPE,
                                text=True, errors="replace")
        if result.returncode:
            raise ValueError(f"bash -n {script.name} failed: {result.stderr.strip()}")
    return version


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="check a prospective tag, e.g. v0.1.0")
    args = parser.parse_args()
    try:
        version = verify(ROOT, args.tag)
    except (ValueError, OSError) as error:
        print(f"Release preflight failed: {error}", file=sys.stderr)
        return 1
    print(f"Release preflight passed for v{version}.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
