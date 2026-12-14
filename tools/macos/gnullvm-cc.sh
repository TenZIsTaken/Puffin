#!/bin/bash
# Rust may switch back to dynamic linking before -lunwind. Explicit
# archives keep the test image and CLI independent of the MinGW DLLs.
set -euo pipefail
lib="$(dirname "$(command -v x86_64-w64-mingw32-clang)")/../x86_64-w64-mingw32/lib"
args=()
for arg in "$@"; do
    case "$arg" in
        -lunwind) args+=("$lib/libunwind.a") ;;
        -lc++) args+=("$lib/libc++.a" "$lib/libc++abi.a" "$lib/libunwind.a") ;;
        *) args+=("$arg") ;;
    esac
done
exec x86_64-w64-mingw32-clang "${args[@]}"
