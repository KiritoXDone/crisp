#!/usr/bin/env bash
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/../.."
umask 022

# Use the compiler target for both the binary path and the package name.
target=${CARGO_BUILD_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}
case "$target" in
    *-linux-*) arch=${target%%-*} ;;
    *) echo "Expected a Linux Rust target, got $target" >&2; exit 1 ;;
esac
CRISP_VISION_ENGINE=$(python3 release/common/build_vision_pack.py "$target")
export CRISP_VISION_ENGINE

# Jammy's SQLite 3.37 lacks sqlite3_error_offset and unixepoch('subsec').
# On older hosts build a private shared library from Cargo's locked amalgamation.
export LIBSQLITE3_SYS_USE_PKG_CONFIG=1
sqlite=
if ! pkg-config --atleast-version=3.42 sqlite3; then
    source_dir=$(cargo metadata --locked --format-version 1 --filter-platform "$target" | python3 -c '
import json, pathlib, sys
manifest, = (p["manifest_path"] for p in json.load(sys.stdin)["packages"] if p["name"] == "libsqlite3-sys")
print(pathlib.Path(manifest).parent / "sqlite3")
')
    export SQLITE3_LIB_DIR="$PWD/target/$target/lib/crisp"
    sqlite="$SQLITE3_LIB_DIR/libsqlite3.so.0"
    mkdir -p "$SQLITE3_LIB_DIR"
    "${CC:-cc}" -O2 -fPIC -shared -Wl,-soname,libsqlite3.so.0 -Wl,-z,relro,-z,now -s \
        -DSQLITE_ENABLE_FTS5 -DSQLITE_ENABLE_COLUMN_METADATA -DSQLITE_THREADSAFE=1 \
        -DSQLITE_DEFAULT_FOREIGN_KEYS=1 -DSQLITE_OMIT_LOAD_EXTENSION \
        "$source_dir/sqlite3.c" -lm -pthread -o "$sqlite"
    ln -sf libsqlite3.so.0 "$SQLITE3_LIB_DIR/libsqlite3.so"
    export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }"'-Clink-arg=-Wl,-rpath,$ORIGIN/../lib/crisp'
fi

export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-Cforce-unwind-tables=no"
if [[ "$target" == x86_64-unknown-linux-gnu ]]; then
    # A stable frame base shortens the call-frame instructions that survive
    # LTO with Rust's prebuilt standard library, even with panic = "abort".
    export RUSTFLAGS="$RUSTFLAGS -Cforce-frame-pointers=yes"
    # Keep constant-time single-backend crypto on x86_64 (matching ARM64)
    # instead of bundling duplicate AVX2/AVX-512 SIMD backends alongside SSE2/u64.
    export RUSTFLAGS="$RUSTFLAGS --cfg curve25519_dalek_backend=\"serial\" --cfg chacha20_force_sse2 --cfg poly1305_force_soft"
fi
final_flags=()
if [[ "$target" == *-unknown-linux-gnu ]]; then
    probe=$(mktemp)
    # Direct rustc probes must use the same linker as Cargo when cross compiling.
    linker_env=CARGO_TARGET_$(printf '%s' "$target" | tr 'a-z-' 'A-Z_')_LINKER
    probe_cmd=(rustc --crate-type bin --target "$target" -o "$probe")
    if [[ -n "${!linker_env:-}" ]]; then
        probe_cmd+=("-Clinker=${!linker_env}")
    fi
    probe_link() {
        "${probe_cmd[@]}" "$@" - <<< 'fn main() {}' 2>/dev/null
    }
    # A cross GCC may default to BFD even if rustc ships a compatible LLD.
    rust_lld="$(rustc --print target-libdir)/../bin/gcc-ld"
    bundled=("-Clink-arg=-B$rust_lld" -Clink-arg=-fuse-ld=lld -Clink-arg=-Wl,--icf=safe)
    if [[ "$arch" == x86_64 && -x "$rust_lld/ld.lld" ]] && probe_link "${bundled[@]}"; then
        final_flags=("${bundled[@]}")
    elif probe_link -Clink-arg=-Wl,--icf=safe; then
        final_flags=(-Clink-arg=-Wl,--icf=safe)
    elif probe_link -Clink-arg=-fuse-ld=lld -Clink-arg=-Wl,--icf=safe; then
        final_flags=(-Clink-arg=-fuse-ld=lld -Clink-arg=-Wl,--icf=safe)
    fi
    # Keep ordinary RELA relocations. Jammy's glibc cannot load DT_RELR.
    if [[ "$target" == x86_64-unknown-linux-gnu ]]; then
        # Omit the optional unwind index, while retaining .eh_frame itself.
        if probe_link "${final_flags[@]}" -Clink-arg=-Wl,--no-eh-frame-hdr; then
            final_flags+=(-Clink-arg=-Wl,--no-eh-frame-hdr)
        fi
        # Fat LTO imports debug info from prebuilt std. Strip that metadata
        # before x86 codegen, so LLVM emits only the required unwind records.
        # Probe a real bitcode link since system LLD can be older than rustc.
        strip_ir=(-Clinker-plugin-lto -Clink-arg=-Wl,--lto-newpm-passes=strip)
        if probe_link "${final_flags[@]}" -Clto=fat -Cpanic=abort "${strip_ir[@]}"; then
            final_flags+=("${strip_ir[@]}")
            # Share repeated instruction sequences across the linked UI and
            # renderer. Probe the LTO backend because LLVM options vary by version.
            outline=-Clink-arg=-Wl,--mllvm=-enable-machine-outliner=always
            if probe_link "${final_flags[@]}" -Clto=fat -Cpanic=abort "$outline"; then
                final_flags+=("$outline")
            fi
        fi
    fi
    rm -f "$probe"
    final_flags+=(-Clink-arg=-Wl,-O2 -Clink-arg=-Wl,--hash-style=gnu)
fi
features=${CRISP_RELEASE_FEATURES-sync}
feature_args=()
if [[ -n "$features" ]]; then
    feature_args=(--features "$features")
fi
cargo rustc -p crisp --release --locked "${feature_args[@]}" --bin crisp --target "$target" --target-dir "$PWD/target" -- "${final_flags[@]}"
binary="target/$target/release/crisp"
if [[ "$target" == *-unknown-linux-gnu ]] && command -v readelf >/dev/null; then
    release/linux/check_glibc.sh "$binary" ${sqlite:+"$sqlite"}
fi
bytes=$(wc -c < "$binary")
echo "$binary is $bytes bytes (limit 8388608)" >&2
if (( bytes == 0 || bytes > 8388608 )); then
    exit 1
fi

out="$PWD/target/release"
mkdir -p "$out"
stage=$(mktemp -d "$out/.tarball.XXXXXX")
trap 'rm -rf "$stage"' EXIT
root="$stage/root"
mkdir -p "$root/bin" "$root/share/applications" "$root/share/metainfo" \
    "$root/share/icons/hicolor/scalable/apps" "$root/share/icons/hicolor/256x256/apps"
install -m 0755 "$binary" "$root/bin/crisp"
install -m 0644 release/linux/crisp.desktop "$root/share/applications/"
install -m 0644 release/linux/crisp.svg "$root/share/icons/hicolor/scalable/apps/"
install -m 0644 release/linux/crisp.png "$root/share/icons/hicolor/256x256/apps/"
install -m 0644 release/linux/io.github.kiritoxdone.Crisp.metainfo.xml "$root/share/metainfo/"
install -m 0644 LICENSE README.md "$root/"

entries=(bin share LICENSE README.md)
if [[ -n "$sqlite" ]]; then
    install -D -m 0644 "$sqlite" "$root/lib/crisp/libsqlite3.so.0"
    entries+=(lib)
fi
archive="$out/crisp-linux-$arch.tar.gz"
tar --sort=name --mtime="@${SOURCE_DATE_EPOCH:-0}" --owner=0 --group=0 --numeric-owner \
    -C "$root" -cf - "${entries[@]}" | gzip -n > "$stage/package.tar.gz"
mv -f "$stage/package.tar.gz" "$archive"
printf '%s\n' "$archive"
