"""Run with python3 -B release/common/test_verify_release.py."""

import json
import plistlib
import tempfile
import unittest
from pathlib import Path

from verify_release import verify


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for name in ("README.md", "README.zh-CN.md", "LICENSE", "release/macos/AppIcon.icns",
                     "release/windows/crisp.ico", "release/linux/crisp.png"):
            self.write(name, "fixture")
        self.write("tools/vscode/package.json", "{}")
        self.write("release/linux/crisp.svg", '<svg xmlns="http://www.w3.org/2000/svg"/>')
        self.write("release/linux/build.sh", "exit 42\n")  # Syntax check only.
        self.meta = "release/linux/io.github.kiritoxdone.Crisp.metainfo.xml"
        self.write(self.meta, "<component/>")
        self.manifest = "release/windows/crisp.exe.manifest"
        self.write(self.manifest, '<assembly xmlns="urn:schemas-microsoft-com:asm.v1">'
                   '<assemblyIdentity version="1.2.3.0" processorArchitecture="*"/></assembly>')
        self.info = "release/macos/Info.plist"
        self.plist = dict(CFBundleVersion="1.2.3", CFBundleShortVersionString="1.2.3")
        self.write(self.info, plistlib.dumps(self.plist).decode())
        self.scoop = "release/windows/scoop/crisp.json"
        self.winget = "release/windows/winget/KiritoXDone.Crisp.yaml"
        self.cask = "release/macos/homebrew/crisp.rb"
        self.set_version("1.2.3")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def set_version(self, version):
        self.write("Cargo.toml", f'[workspace.package]\nversion = "{version}" # release\n'
                   '[package]\nversion = "9.9.9"\n')
        url_x64 = f"https://github.com/KiritoXDone/crisp/releases/download/v{version}/crisp-windows-x86_64.zip"
        url_arm64 = f"https://github.com/KiritoXDone/crisp/releases/download/v{version}/crisp-windows-arm64.zip"
        self.write(self.scoop, json.dumps({
            "version": version,
            "architecture": {"64bit": {"url": url_x64}, "arm64": {"url": url_arm64}},
        }))
        self.write(self.winget, f"PackageVersion: '{version}'\nManifestVersion: 1.9.0\n"
                   f"Installers:\n  - Architecture: x64\n    InstallerUrl: {url_x64}\n"
                   f"  - Architecture: arm64\n    InstallerUrl: {url_arm64}\n")
        self.write(self.cask, f'  version "{version}"\n')
        self.write("CHANGELOG.md", f"## [{version}] - Unreleased\n")

    def test_tags_and_native_versions(self):
        self.assertEqual(verify(self.root), "1.2.3")
        self.assertEqual(verify(self.root, "v1.2.3"), "1.2.3")
        for tag in ("1.2.3", "v1.2.4", "v1.2.3-rc.1"):
            with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, "release tag"):
                verify(self.root, tag)
        self.set_version("1.2.3-rc.1")
        self.assertEqual(verify(self.root, "v1.2.3-rc.1"), "1.2.3-rc.1")
        self.set_version("1.2.3-rc.01")
        with self.assertRaisesRegex(ValueError, "workspace.package.version"):
            verify(self.root)

    def test_appstream_uses_newest_release(self):
        self.write(self.meta, '<component><releases><release version="1.2.3"/>'
                   '<release version="1.2.2"/></releases></component>')
        verify(self.root)
        self.write(self.meta, '<component><releases><release version="1.2.2"/></releases></component>')
        with self.assertRaisesRegex(ValueError, "AppStream"):
            verify(self.root)

    def test_mismatches_and_invalid_metadata(self):
        for name, bad, message in [
            (self.info, plistlib.dumps({**self.plist, "CFBundleVersion": "2"}).decode(), "CFBundleVersion"),
            (self.info, plistlib.dumps({"CFBundleVersion": "1.2.3"}).decode(), "CFBundleShortVersionString"),
            (self.manifest, '<assembly xmlns="urn:schemas-microsoft-com:asm.v1">'
             '<assemblyIdentity version="1.2.3.1"/></assembly>', "assemblyIdentity"),
            (self.manifest, '<assembly xmlns="urn:schemas-microsoft-com:asm.v1">'
             '<assemblyIdentity version="1.2.3.0" processorArchitecture="amd64"/></assembly>', "processorArchitecture"),
            (self.scoop, '{"version":"1.2.4"}', "Scoop"),
            (self.scoop, '{"version":"1.2.3","architecture":{"64bit":{"url":"old"},"arm64":{"url":"old"}}}', "Scoop 64bit download"),
            (self.scoop, '{"version":"1.2.3","architecture":{"64bit":{"url":"https://github.com/KiritoXDone/crisp/releases/download/v1.2.3/crisp-windows-x86_64.zip"},"arm64":{"url":"old"}}}', "Scoop arm64 download"),
            (self.winget, "PackageVersion: 1.2.4", "winget"),
            (self.winget, "PackageVersion: 1.2.3\n    InstallerUrl: old", "winget InstallerUrl"),
            (self.cask, 'version "1.2.4"', "Homebrew"),
            ("CHANGELOG.md", "## [1.2.30]\nSee [1.2.3]", "CHANGELOG"),
            (self.meta, "<component>", "metainfo"),
            ("release/linux/crisp.svg", "<svg>", "crisp.svg"),
            ("tools/vscode/package.json", '{"oops":NaN}', "package.json"),
            (self.scoop, "{", "crisp.json"),
            ("release/windows/crisp.ico", "", "crisp.ico"),
            ("release/linux/crisp.png", "", "crisp.png"),
        ]:
            with self.subTest(name=name):
                path = self.root / name
                original = path.read_bytes()
                self.write(name, bad)
                try:
                    with self.assertRaisesRegex(ValueError, message):
                        verify(self.root)
                finally:
                    path.write_bytes(original)

    def test_all_shell_scripts_are_checked(self):
        self.write("release/macos/broken.sh", "if true; then\n")
        with self.assertRaisesRegex(ValueError, "bash -n broken.sh"):
            verify(self.root)


if __name__ == "__main__":
    unittest.main()
