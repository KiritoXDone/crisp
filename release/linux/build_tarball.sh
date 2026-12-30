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

# Use the distribution's SQLite with FTS5. Release builds already use
# panic = "abort", so omit dead unwind tables and enable safe ICF (when
# supported by the linker) plus packed relative relocations on glibc
# to stay well within the 8 MiB budget on both x86_64 and aarch64.
export LIBSQLITE3_SYS_USE_PKG_CONFIG=1
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-Cforce-unwind-tables=no"
if [[ "$target" == x86_64-unknown-linux-gnu ]]; then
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
    if probe_link "${final_flags[@]}" -Clink-arg=-Wl,-z,pack-relative-relocs; then
        final_flags+=(-Clink-arg=-Wl,-z,pack-relative-relocs)
    fi
    if [[ "$target" == x86_64-unknown-linux-gnu ]]; then
        # Fat LTO imports debug info from prebuilt std. Strip that metadata
        # before x86 codegen, so LLVM emits only the required unwind records.
        # Probe a real bitcode link since system LLD can be older than rustc.
        strip_ir=(-Clinker-plugin-lto -Clink-arg=-Wl,--lto-newpm-passes=strip)
        if probe_link "${final_flags[@]}" -Clto=fat -Cpanic=abort "${strip_ir[@]}"; then
            final_flags+=("${strip_ir[@]}")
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
    "$root/share/icons/hicolor/scalable/apps"
install -m 0755 "$binary" "$root/bin/crisp"
install -m 0644 release/linux/crisp.desktop "$root/share/applications/"
install -m 0644 release/linux/crisp.svg "$root/share/icons/hicolor/scalable/apps/"
install -m 0644 release/linux/io.github.kiritoxdone.Crisp.metainfo.xml "$root/share/metainfo/"
install -m 0644 LICENSE README.md "$root/"

archive="$out/crisp-linux-$arch.tar.gz"
tar --sort=name --mtime="@${SOURCE_DATE_EPOCH:-0}" --owner=0 --group=0 --numeric-owner \
    -C "$root" -cf - bin share LICENSE README.md | gzip -n > "$stage/package.tar.gz"
mv -f "$stage/package.tar.gz" "$archive"
printf '%s\n' "$archive"
