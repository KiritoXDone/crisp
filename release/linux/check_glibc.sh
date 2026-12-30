#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

max=${CRISP_LINUX_MAX_GLIBC:-2.35}
if [[ "$max" != auto && ! "$max" =~ ^[0-9]+\.[0-9]+$ ]]; then
    echo "Expected CRISP_LINUX_MAX_GLIBC to be a version such as 2.35 or auto" >&2
    exit 1
fi

for binary in "$@"; do
    # Check weak references too. Older linkers may emit DT_RELR without its ABI tag.
    elf=$(readelf -V -d "$binary")
    if [[ "$elf" == *GLIBC_ABI_DT_RELR* || "$elf" == *"(RELR)"* ]]; then
        echo "$binary uses DT_RELR, which requires glibc 2.36 or later" >&2
        exit 1
    fi
    required=$(sed -nE 's/.*Name: GLIBC_([0-9.]+).*/\1/p' <<< "$elf" | sort -V | tail -n1)
    echo "$binary requires glibc ${required:-none} (limit $max)" >&2
    if [[ -n "$required" && "$max" != auto ]] && ! printf '%s\n' "$required" "$max" | sort -V -C; then
        exit 1
    fi
done
