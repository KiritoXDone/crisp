#!/usr/bin/env bash
# Ubuntu 22.04 and 24.04 packages: dbus-x11 python3-pil python3-dbus python3-gi zenity fonts-dejavu-core fonts-noto-cjk
# Snap: python3-gi gir1.2-gtk-3.0 at-spi2-core libatk-adaptor
# Both: xvfb xauth xdotool x11-utils libxkbcommon-x11-0
# X11: openbox xclip x11-xserver-utils, plus xcompmgr and hsetroot for x11-composited
# Wayland: sway swaybg wl-clipboard grim
# Run as a regular user in a disposable session with no existing Crisp endpoint.
# cargo build --locked --features sync
# tools/desktop/linux_smoke.sh [x11|x11-composited|wayland|wayland-2x] [path/to/crisp] [evidence-directory] [snap [path/to/winc]]
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
backend=${1:-x11}
bin=$(realpath "${2:-target/debug/crisp}")
out=$(realpath -m "${3:-target/desktop-qa/linux/$backend}")
if [[ ! -x $bin || $EUID == 0 || $# -gt 5 || ${4:-snap} != snap ]]; then
    echo "Use an unprivileged account and a built Crisp binary." >&2
    exit 2
fi
reference=
if [[ $# == 5 ]]; then
    reference=$(realpath "$5")
    [[ $4 == snap && -f $reference && -x $reference ]] || exit 2
fi

session=$backend
case $backend in
    x11) screen=1440x900 ;;
    x11-composited) screen=1440x900; session=x11 ;;
    wayland) screen=1600x960 ;; # Sway receives pointer and keyboard input from Xvfb.
    wayland-2x) screen=3000x1920; session=wayland ;;
    *) echo "Expected x11, x11-composited, wayland or wayland-2x" >&2; exit 2 ;;
esac

mkdir -p "$out"
home=$(mktemp -d /tmp/crisp-desktop.XXXXXXXX)
trap 'rm -rf -- "$home"' EXIT
mkdir "$home/run"
# No inherited display, clipboard, compositor socket, session bus or preferences.
# A private XDG data directory keeps the real OS clipboard monitor enabled.
env -i PATH=/usr/bin:/bin HOME="$home" LANG=C.UTF-8 TMPDIR="$home" \
    XDG_RUNTIME_DIR="$home/run" XDG_DATA_HOME="$home/data" XDG_CONFIG_HOME="$home/config" \
    GSK_RENDERER=cairo GTK_A11Y=none GDK_BACKEND="$session" XDG_SESSION_TYPE="$session" \
    xvfb-run -a -s "-screen 0 ${screen}x24 -dpi 96 -noreset -nolisten tcp" \
    dbus-run-session -- python3 -u tools/desktop/linux_smoke.py "$bin" "$out" "$backend" "${4:-}" "$reference" \
    2>&1 | tee "$out/run.log"
