#!/bin/bash
# Driver for the Windows CLI and the synthetic title. No game files required.
set -euo pipefail
source "$(dirname "$0")/toolchain.sh"
out="$ROOT/target/macos"
mkdir -p "$out"
/usr/bin/clang -Wall -Wextra -Werror -fobjc-arc -framework Metal -framework MetalFX -framework Foundation \
    tools/macos/metal-probe.m -o "$out/metal-probe"
/usr/bin/clang -Wall -Wextra -Werror -O2 tools/macos/memory.c -o "$out/memory"
if [[ -z "${DXC:-}" ]]; then
    : "${DXC_LIB:?Run ./start-macos.sh build or set DXC_LIB to libdxcompiler.dylib}"
    export DXC="$out/dxc-d3dmetal"
    if [[ ! -x "$DXC" || tools/macos/dxc-d3dmetal.cpp -nt "$DXC" ]]; then
        /usr/bin/clang++ -arch x86_64 -std=c++17 -O2 tools/macos/dxc-d3dmetal.cpp -o "$DXC"
    fi
fi
export ROSETTA_ADVERTISE_AVX=1
x86_64-w64-mingw32-clang -Wall -Wextra -Werror -O2 tools/macos/lighting-probe.c \
    -o "$out/lighting-probe.exe" -ld3d12 -ldxgi -ld3dcompiler_47
cargo build --locked --target "$TARGET" --profile macdev -p larp --bin puffin
cargo build --locked --target "$TARGET" --release --target-dir target/fixtures \
    --manifest-path tests/fixtures/stand-in/Cargo.toml
cargo build --locked --target "$TARGET" --profile macdev -p larp-hle --example mac_smoke
