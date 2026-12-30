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
if [[ "$target" == *-unknown-linux-gnu ]]; then
    probe=$(mktemp)
    probe_args=(--crate-type bin --target "$target" -o "$probe")
    # Direct rustc probes need the same linker as a cross-target Cargo build.
    linker_var="CARGO_TARGET_$(tr '[:lower:]-' '[:upper:]_' <<< "$target")_LINKER"
    if [[ -n "${!linker_var:-}" ]]; then
        probe_args+=("-Clinker=${!linker_var}")
    fi
    lld_args=()
    if rustc "${probe_args[@]}" -Clink-arg=-Wl,--icf=safe - <<< 'fn main() {}' 2>/dev/null; then
        lld_args+=(-Clink-arg=-Wl,--icf=safe)
    elif command -v ld.lld >/dev/null && rustc "${probe_args[@]}" -Clink-arg=-fuse-ld=lld \
        -Clink-arg=-Wl,--icf=safe - <<< 'fn main() {}' 2>/dev/null; then
        lld_args+=(-Clink-arg=-fuse-ld=lld -Clink-arg=-Wl,--icf=safe)
    fi
    if (( ${#lld_args[@]} )); then
        export RUSTFLAGS="$RUSTFLAGS ${lld_args[*]}"
    fi
    # Omit only the optional unwind index on x86_64. Keep .eh_frame and
    # ordinary RELA relocations so the loader on glibc 2.35 can start Crisp.
    if [[ "$arch" == x86_64 ]] && rustc "${probe_args[@]}" "${lld_args[@]}" \
        -Clink-arg=-Wl,--no-eh-frame-hdr - <<< 'fn main() {}' 2>/dev/null; then
        export RUSTFLAGS="$RUSTFLAGS -Clink-arg=-Wl,--no-eh-frame-hdr"
    fi
    rm -f "$probe"
    export RUSTFLAGS="$RUSTFLAGS -Clink-arg=-Wl,-O2 -Clink-arg=-Wl,--hash-style=gnu"
fi
features=${CRISP_RELEASE_FEATURES-sync}
feature_args=()
if [[ -n "$features" ]]; then
    feature_args=(--features "$features")
fi
cargo build -p crisp --release --locked "${feature_args[@]}" --bin crisp --target "$target" --target-dir "$PWD/target"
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
