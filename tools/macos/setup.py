"""Install the pinned Mac build tools in a user cache, without changing shell profiles."""
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            checksum.update(block)
    return checksum.hexdigest()


FXC_SHA = "4432bbd1a390874f3f0a503d45cc48d346abc3a8c0213c289f4b615bf0ee84f3"
FXC_URL = "https://raw.githubusercontent.com/mozilla/fxc2/807d26f4e4e9e9d0d0d6c1e05493b28eafb20e91/dll/d3dcompiler_47.dll"
LLVM_URL = "https://github.com/mstorsjo/llvm-mingw/releases/download/20261202/llvm-mingw-20261202-ucrt-macos-universal.tar.xz"
WINE_URL = "https://github.com/metalsharp/MetalSharp-Wine/releases/download/v15.0/MetalSharp-Wine-15.0-x86_64.zip"
WINE_APP = "MetalSharp-Wine-x86_64.app"


def fetch(path, url, expected):
    if path.exists():
        if digest(path) != expected:
            raise ValueError(f"Unexpected SHA-256 for {path}. Existing file left intact.")
        return
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
        part = Path(tmp) / "download"
        print(f"Downloading {path.name}", flush=True)
        subprocess.run(["/usr/bin/curl", "--proto", "=https", "--retry", "3", "-fL",
                        "--progress-bar", "-o", part, url], check=True)
        if digest(part) != expected:
            raise ValueError(f"SHA-256 mismatch for {path.name}")
        part.rename(path)


def install(tools):
    tools.mkdir(exist_ok=True, parents=True)
    init = tools / "rustup-init"
    if not (tools / "cargo/bin/cargo").is_file():
        fetch(init, "https://static.rust-lang.org/rustup/archive/1.29.3/aarch64-apple-darwin/rustup-init",
              "63752a1919a3a4793173ec70f8f212621a7ce38ba6a246095984482f4de20f9f")
        init.chmod(0o700)
        env = dict(os.environ, CARGO_HOME=str(tools/"cargo"), RUSTUP_HOME=str(tools/"rustup"))
        env.pop("RUSTUP_TOOLCHAIN", None)
        subprocess.run([init, "-y", "--no-modify-path", "--profile", "minimal",
                        "--default-toolchain", os.environ["RUSTUP_TOOLCHAIN"], "--target", os.environ["TARGET"]],
                       env=env, cwd=tools, check=True)
    if not (tools / "llvm-mingw").exists():
        archive = tools / "llvm.tar.xz"
        fetch(archive, LLVM_URL, "cbf33e0d169989c45f250c01e22f6db85471def1c53474a9b408419de2f2e4fa")
        with tempfile.TemporaryDirectory(dir=tools) as tmp:
            dst = Path(tmp) / "llvm-mingw"
            dst.mkdir()
            subprocess.run(["/usr/bin/tar", "-xf", archive, "-C", dst, "--strip-components", "1"], check=True)
            dst.rename(tools / "llvm-mingw")
    fetch(tools / "d3dcompiler_47.dll", FXC_URL, FXC_SHA)
    if not (tools / "wine" / WINE_APP).exists():
        archive = tools / "wine.zip"
        fetch(archive, WINE_URL, "292a47cc608372ee9e8812eaa703856d09146503910122b711886cb26fab562c")
        with tempfile.TemporaryDirectory(dir=tools) as tmp:
            subprocess.run(["/usr/bin/ditto", "-xk", archive, tmp], check=True)
            app = Path(tmp) / WINE_APP
            subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", app], check=True)
            (tools / "wine").mkdir(exist_ok=True)
            app.rename(tools / "wine" / WINE_APP)
