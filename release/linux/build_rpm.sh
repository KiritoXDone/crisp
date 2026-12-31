#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 022

if ! command -v rpmbuild >/dev/null; then
    echo "Install rpmbuild (rpm) to build RPM packages." >&2
    exit 1
fi

archive=${1:-}
if [[ -z "$archive" ]]; then
    archive=$(release/linux/build_tarball.sh)
fi
if [[ ! -f "$archive" ]]; then
    echo "Expected tarball at $archive" >&2
    exit 1
fi

arch=${archive##*/crisp-linux-}
arch=${arch%.tar.gz}
case "$arch" in
    x86_64|aarch64) ;;
    *) echo "Unsupported Linux architecture '$arch' in $archive" >&2; exit 1 ;;
esac

read -r rpm_version rpm_release < <(python3 -B -c '
import pathlib, re
text = pathlib.Path("Cargo.toml").read_text(encoding="utf-8")
m = re.search(r"(?ms)^\[workspace\.package\][^\[]*?^\s*version\s*=\s*\"([^\"]+)\"", text)
if not m:
    raise SystemExit("Failed to read workspace.package.version")
ver = m.group(1)
if "-" in ver:
    core, pre = ver.split("-", 1)
    safe_pre = re.sub(r"[^0-9A-Za-z._]", ".", pre)
    print(f"{core} 0.1.{safe_pre}")
else:
    print(f"{ver} 1")
')

out="$PWD/target/release"
mkdir -p "$out"
stage=$(mktemp -d "$out/.rpm.XXXXXX")
trap 'rm -rf "$stage"' EXIT

extract="$stage/extract"
topdir="$stage/rpmbuild"
mkdir -p "$extract" "$topdir"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}
tar -xzf "$archive" -C "$extract"

bytes=$(wc -c < "$extract/bin/crisp")
if (( bytes == 0 || bytes > 8388608 )); then
    echo "Invalid crisp binary size inside $archive: $bytes bytes" >&2
    exit 1
fi

private_sqlite=0
if [[ -f "$extract/lib/crisp/libsqlite3.so.0" ]]; then
    private_sqlite=1
fi
spec="$topdir/SPECS/crisp.spec"
cat > "$spec" <<EOF
%global debug_package %{nil}
%global __strip /bin/true
%global __os_install_post %{nil}
%global _build_id_links none

Name:           crisp
Version:        ${rpm_version}
Release:        ${rpm_release}
Summary:        Native screenshot and clipboard manager with annotation and search
License:        GPL-3.0-or-later
URL:            https://github.com/KiritoXDone/crisp
AutoReqProv:    no
Recommends:     /usr/bin/curl
%if !${private_sqlite}
Requires:       libsqlite3.so.0()(64bit)
%endif

%description
Crisp is a pure CPU-rendered screenshot capture, annotation, floating pin,
and searchable clipboard history manager with optional encrypted LAN and
Tailscale clipboard sync.

%install
install -D -m 0755 "${extract}/bin/crisp" "%{buildroot}/usr/bin/crisp"
%if ${private_sqlite}
install -D -m 0644 "${extract}/lib/crisp/libsqlite3.so.0" "%{buildroot}/usr/lib/crisp/libsqlite3.so.0"
%endif
install -D -m 0644 "${extract}/share/applications/crisp.desktop" "%{buildroot}/usr/share/applications/crisp.desktop"
install -D -m 0644 "${extract}/share/icons/hicolor/scalable/apps/crisp.svg" "%{buildroot}/usr/share/icons/hicolor/scalable/apps/crisp.svg"
install -D -m 0644 "${extract}/share/icons/hicolor/256x256/apps/crisp.png" "%{buildroot}/usr/share/icons/hicolor/256x256/apps/crisp.png"
install -D -m 0644 "${extract}/share/metainfo/io.github.kiritoxdone.Crisp.metainfo.xml" "%{buildroot}/usr/share/metainfo/io.github.kiritoxdone.Crisp.metainfo.xml"
install -D -m 0644 "${extract}/LICENSE" "%{buildroot}/usr/share/licenses/crisp/LICENSE"
install -D -m 0644 "${extract}/README.md" "%{buildroot}/usr/share/doc/crisp/README.md"

%files
%license /usr/share/licenses/crisp/LICENSE
%doc /usr/share/doc/crisp/README.md
/usr/bin/crisp
%if ${private_sqlite}
/usr/lib/crisp
%endif
/usr/share/applications/crisp.desktop
/usr/share/icons/hicolor/scalable/apps/crisp.svg
/usr/share/icons/hicolor/256x256/apps/crisp.png
/usr/share/metainfo/io.github.kiritoxdone.Crisp.metainfo.xml
EOF

rpmbuild -bb --quiet --target "$arch" --define "_topdir $topdir" "$spec" >&2
built="$topdir/RPMS/$arch/crisp-${rpm_version}-${rpm_release}.${arch}.rpm"
if [[ ! -f "$built" ]]; then
    echo "Expected built RPM at $built" >&2
    exit 1
fi

rpm_name="crisp-${rpm_version}-${rpm_release}.${arch}.rpm"
mv -f "$built" "$out/$rpm_name"
echo "$out/$rpm_name is $(wc -c < "$out/$rpm_name") bytes" >&2
printf '%s\n' "$out/$rpm_name"
