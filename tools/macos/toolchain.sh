# Source from Bash entry points in tools/macos. Use an isolated Rust installation
# if available. Nothing is added to the user's shell profile.
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
VTOOLS="${PUFFIN_TOOLS:-$HOME/Library/Caches/puffin-dev}"
# Reuse the pinned Mac toolchain when migrating an existing installation.
# Wine prefixes, user data and GPU caches always live in Puffin's own profile.
legacy="$HOME/Library/Caches/vodka-dev"
if [[ -z "${PUFFIN_TOOLS:-}" && ! -e "$VTOOLS" && -x "$legacy/cargo/bin/cargo" &&
      -x "$legacy/llvm-mingw/bin/x86_64-w64-mingw32-clang" &&
      -x "$legacy/wine/MetalSharp-Wine-x86_64.app/Contents/MacOS/wine" &&
      -f "$legacy/d3dcompiler_47.dll" ]]; then
    VTOOLS="$legacy"
fi
export PUFFIN_TOOLS="$VTOOLS"
if [[ -x "$VTOOLS/cargo/bin/cargo" ]]; then
    export CARGO_HOME="$VTOOLS/cargo" RUSTUP_HOME="$VTOOLS/rustup"
    export PATH="$CARGO_HOME/bin:$PATH"
fi
export PATH="$VTOOLS/llvm-mingw/bin:$PATH"
export RUSTUP_TOOLCHAIN="$(awk -F'"' '/^channel = /{print $2}' "$ROOT/rust-toolchain.toml")"
export TARGET=x86_64-pc-windows-gnullvm
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER="$ROOT/tools/macos/gnullvm-cc.sh"
export CC_x86_64_pc_windows_gnullvm=x86_64-w64-mingw32-clang
export CXX_x86_64_pc_windows_gnullvm=x86_64-w64-mingw32-clang++
export AR_x86_64_pc_windows_gnullvm=llvm-ar
export CXXSTDLIB_x86_64_pc_windows_gnullvm=c++
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS="-C target-cpu=x86-64-v3 -C link-arg=-static"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"
cd "$ROOT"
