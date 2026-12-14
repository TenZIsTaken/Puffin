"""Local-only Apple silicon runner for Puffin. Launch through start-macos.sh."""
import argparse
from contextlib import contextmanager, nullcontext
import fcntl
import json
import os
from pathlib import Path
import plistlib
import re
import select
import shutil
import stat
import subprocess
import sys
import tempfile

import cpu_workers
import setup

ROOT = Path(__file__).resolve().parents[2]
CALLER = Path(os.getenv("PUFFIN_CWD", str(ROOT)))
TOOLS = Path(os.getenv("PUFFIN_TOOLS", str(Path.home() / "Library/Caches/puffin-dev"))).expanduser().resolve()
HOME = Path(os.getenv("PUFFIN_HOME", str(Path.home() / "Library/Application Support/Puffin-Mac"))).expanduser().resolve()
TARGET = "x86_64-pc-windows-gnullvm"
OUT = ROOT / "target" / TARGET / "macdev"
MAC = ROOT / "tools/macos"
GAME_HASH = "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993"
TITLE = "game_scarlett_master.exe"
TITLE_ID = "7952987A"
# D3DMetal groups its own disk caches by the Windows executable basename.
# Keep one stable namespace for lazy replay, separate from full precaching.
LAZY_EXE = "puffin-lazy.exe"
PRIVATE = """(version 1)
(allow default)
(deny network-outbound (remote tcp) (remote udp))
(deny file-write* (subpath (param "SOURCE")) (subpath (param "PACKAGE")))"""


def windows(path):
    name = str(path)
    if not path.is_absolute() or any(c in name for c in ":\\\n\r"):
        raise ValueError(f"Cannot represent as a Wine path: {path}")
    return "Z:" + name.replace("/", "\\")


def outside_source(path):
    for parent in (path, *path.parents):
        if (parent / ".larp-root").exists():
            raise ValueError(f"Keep local state outside source checkouts: {path}")


def check_output_directory(path):
    """Validate resolved destinations before creating a profile or tool cache."""
    resolved = path.resolve()
    outside_source(resolved)
    if any((parent / TITLE).is_file() for parent in (resolved, *resolved.parents)):
        raise ValueError("Keep application state outside the game directory.")


def title(path):
    if path:
        value = (CALLER / Path(path).expanduser()).resolve()
        choices = [value] if value.is_file() else [value / TITLE, value / "game" / TITLE]
    else:
        directory = ROOT.parent / "Games"
        choices = [*directory.glob("*/game/" + TITLE), *directory.glob("*/" + TITLE)]
    found = [p.resolve() for p in choices if p.is_file()]
    if len(found) != 1:
        raise ValueError("Specify one game directory or title executable.")
    exe = found[0]
    outside_source(exe)
    if HOME == exe.parent or exe.parent in HOME.parents:
        raise ValueError("Keep application state outside the game directory.")
    if setup.digest(exe) != GAME_HASH:
        raise ValueError("Unsupported executable. The Mac preview targets build 1.0.2.1.")
    return exe


def cache_folder(state, version, mode, backend="d3dmetal"):
    return state / "cache" / f"{backend}-{version}-{mode}"


def alternate_shaders(state, version, mode, backend):
    # Only Puffin's content-keyed DXIL can be read from another mode.
    # Driver blobs and pipeline catalogs must stay in their own cache.
    other = "0" if mode == "1" or backend == "mullion" else "1"
    folder = cache_folder(state, version, other) / "shaders"
    if folder.is_dir():
        check_output_directory(folder)
        return {"LARP_MACOS_DXIL_FALLBACK": windows(folder)}
    return {}


def runtime(test, mode=None, backend="d3dmetal"):
    app = TOOLS / "wine" / setup.WINE_APP / "Contents"
    wine = app / "MacOS/wine"
    lib = app / "share/metalsharp/runtime/d3dmetal-gptk4-beta4"
    res = lib / "external/D3DMetal.framework/Versions/A/Resources"
    compiler = TOOLS / "d3dcompiler_47.dll"
    for path in (wine, res / "libdxcompiler.dylib", lib / "wine/x86_64-windows/d3d12.dll", compiler):
        if not path.is_file():
            raise ValueError(f"Missing {path}. Run ./start-macos.sh setup first.")
    if setup.digest(compiler) != setup.FXC_SHA:
        raise ValueError("Unexpected shader compiler checksum.")
    driver = version = plistlib.loads((res / "Info.plist").read_bytes())["CFBundleShortVersionString"]
    state = HOME / ("tests" if test else "local")
    if mode is None:
        mode = os.environ.get("D3DM_MTL4", "0")
    if mode not in ("0", "1"):
        raise ValueError("D3DM_MTL4 must be 0 or 1.")
    if backend == "mullion":
        # This is the DXMT-derived D3D12 -> Metal backend in MetalSharp Wine.
        # Keep driver-specific outputs and history separate from D3DMetal.
        native = app / "lib/dxmt"
        for file in ("x86_64-unix/winemetal.so", "x86_64-windows/winemetal.dll",
                     "x86_64-windows/d3d12.dll", "x86_64-windows/d3d12core.dll", "x86_64-windows/dxgi.dll"):
            if not (native / file).is_file():
                raise ValueError(f"Missing Mullion component {file} in MetalSharp Wine.")
        version = setup.digest(native / "x86_64-windows/d3d12core.dll")[:16]
    cache = cache_folder(state, version, mode, backend)
    for directory in (state, state/"data", state/"bin", state/"prefix", cache):
        check_output_directory(directory)
        directory.mkdir(parents=True, exist_ok=True)
    # Runtime settings adapted from mathiash98/vodka-macos f1fa732.
    # Do not inherit a different prefix, DLL overrides or external game paths.
    env = {k: v for k, v in os.environ.items() if not k.startswith(
        ("WINE", "LARP_", "CX_", "D3DM_", "ROSETTA_", "PUFFIN_", "VODKA_", "MULLION_", "DXMT_"))}
    env.update(WINEPREFIX=str(state/"prefix"), ROSETTA_ADVERTISE_AVX="1",
               WINEDLLPATH=f"{lib}/wine:{app}/lib/wine", WINEDEBUG="-all",
               WINEDLLOVERRIDES="winemenubuilder.exe,mscoree,mshtml,winedbg.exe=;d3d12,d3d12core,dxgi=b;d3dcompiler_47=n,b",
               GRAPHICS_BACKEND="d3dmetal", D3DMETAL_RUNTIME_DIR=str(lib),
               D3DM_MTL4=mode, D3DM_SUPPORT_DXR="1", D3DM_ENABLE_METALFX="0",
               LARP_D3DMETAL_VERSION=version, LARP_DATA_DIR=windows(state/"data"),
               LARP_CACHE_DIR=windows(cache), LARP_SHADER_REPLACE=windows(ROOT/"target/shader-replace"),
               LARP_NO_MODS="1", LARP_LOG="info", NO_COLOR="1", LARP_VIEW_JOIN="0",
               LARP_MACOS_BUNDLED_SHADERS="1",
               LARP_MACOS_PRELOAD_EXTRA="320", LARP_MACOS_PRELOAD_RANK="1",
               LARP_MACOS_PSO_HINTS="1", LARP_MACOS_PSO_LATE="64", LARP_THIN_EARLY_PRIORITY="1",
               LARP_LAZY_PIPELINES="1", LARP_LAZY_DRAWN_REPLAY="1", LARP_SUBRENDER_WORKERS="5",
               LARP_ARENA_KEEP="32", LARP_CARD_HEAP_MB="64", LARP_KEPT_MIPS_MB="64",
               LARP_MACOS_SMALL_HEAPS="1", LARP_MACOS_LAZY_ALIAS="1",
               LARP_COMPACT_TEXTURES="worker", LARP_HEAP_DIRECT="1", LARP_MACOS_DESPECKLE="1",
               LARP_INFLATE_CACHE_MB="0", LARP_INFLATE="zlib",
               LARP_UPSCALER="off", LARP_FRAME_GENERATION="off", LARP_FRAME_RATE="30",
               LARP_RESOLUTION="1280x720", LARP_DISPLAY_MODE="windowed",
               LARP_SCALING_MODE="1/1", LARP_MOTION_BLUR="off", LARP_DEPTH_OF_FIELD="off",
               LARP_DROP_UNBUILT_RT="1", LARP_GUARD_RT_DISPATCH="1", LARP_WAIT_PIPELINES="1",
               LARP_PLAIN_INTS="1", LARP_COALESCE_SENDS="0", LARP_CARD_WAIT_BOUND_S="15",
               PUFFIN_COMPARE_TRANSLATOR="rosetta")
    env.update(cpu_workers.worker_defaults())
    if not test:
        env.update(alternate_shaders(state, driver, mode, backend))
    # Rejoining live XMem mappings lost counter writes in the Wine stress test.
    # Keep that debugging override out of the Mac runner.
    for key in ("LARP_MACOS_QUICK_START", "LARP_MACOS_DESPECKLE", "LARP_LAZY_PIPELINES",
                "LARP_MACOS_SMALL_HEAPS", "LARP_MACOS_SHARE_STATES", "LARP_MACOS_RECLAIM",
                "LARP_MACOS_LAZY_ALIAS", "LARP_MACOS_SMALL_SLABS", "LARP_TEX_BLOCK_MB", "LARP_MIPS_READ_POOL_MB",
                "LARP_MACOS_PRELOAD_EXTRA", "LARP_DRAW_SCALE", "LARP_THIN_THREADS", "LARP_THIN_EARLY_PRIORITY",
                "LARP_MACOS_PRELOAD_RANK", "LARP_MACOS_PSO_HINTS", "LARP_MACOS_PSO_LATE", "LARP_PSO_HINT_TRACE",
                "LARP_HEAP_DIRECT", "LARP_OBJECT_DIRECT", "LARP_RT",
                "LARP_PIPELINE_WORKERS", "LARP_IN_WORLD_PIPELINE_WORKERS", "LARP_PERF_OVERLAY",
                "LARP_LAZY_DRAWN_REPLAY", "LARP_SCALING_MODE", "LARP_MOTION_BLUR", "LARP_DEPTH_OF_FIELD",
                "LARP_ALIAS_SHARE", "LARP_PROMOTE_BINDINGS", "LARP_TEXTURE_DETAIL", "LARP_DSTORAGE_WORKERS", "LARP_COMPACT_TEXTURES"):
        if key in os.environ:
            env[key] = os.environ[key]
    if backend == "mullion":
        env.pop("D3DMETAL_RUNTIME_DIR")
        env.update(GRAPHICS_BACKEND="dxmt", WINEDLLPATH=f"{native}:{app}/lib/wine",
                   WINEDLLOVERRIDES="winemetal=b;" + env["WINEDLLOVERRIDES"],
                   MULLION_D3D12_METAL4=mode, LARP_MACOS_MULLION="1")
        print(f"Rosetta / Mullion {version}, MULLION_D3D12_METAL4={mode}", flush=True)
    else:
        print(f"Rosetta / D3DMetal {version}, D3DM_MTL4={mode}", flush=True)
    return wine, state, env, res/"libdxcompiler.dylib"


# Only the title's built-in 16:9 outputs. Other sizes require additional
# patches, and only 1280x720 has a checked native temporal scale override.
GRAPHICS_OPTIONS = (
    ("resolution", "LARP_RESOLUTION", ("1280x720", "1664x936", "1920x1080", "2560x1440", "3840x2160"),
     "output size at launch (default 1280x720)"),
    ("scaling-mode", "LARP_SCALING_MODE", ("1/1", "2/3"),
     "temporal render scale (1/1 at 1280x720 only, 2/3 at larger sizes)"),
    ("display-mode", "LARP_DISPLAY_MODE", ("windowed", "borderless"), "window mode at launch"),
    ("frame-rate", "LARP_FRAME_RATE", ("20", "30", "40", "60"), "title frame-rate cap in FPS"),
    ("texture-detail", "LARP_TEXTURE_DETAIL", ("0", "1", "2"), "streamed texture levels to drop (0 for full)"),
    ("motion-blur", "LARP_MOTION_BLUR", ("on", "off"), "motion blur"),
    ("depth-of-field", "LARP_DEPTH_OF_FIELD", ("on", "off"), "depth of field"),
    ("despeckle", "LARP_MACOS_DESPECKLE", ("0", "1"), "SDR scene filter"),
    ("perf-overlay", "LARP_PERF_OVERLAY", ("0", "1"), "show the performance overlay at launch"),
)


def add_graphics_options(parser):
    group = parser.add_argument_group("Graphics for play, prepare and prepare-pipelines")
    for name, _, choices, help_text in GRAPHICS_OPTIONS:
        group.add_argument("--" + name, choices=choices, help=help_text)
    group.add_argument("--upscaler", choices=("game", "metalfx"), help="MetalFX supports 1280x720 and 1920x1080 output")
    group.add_argument("--frame-generation", choices=("off", "2x"), help="2x requires MetalFX and Metal 4")
    group.add_argument("--metal-mode", choices=("3", "4"), help="graphics translation mode (also applies to probe)")
    group.add_argument("--backend", choices=("d3dmetal", "mullion"), default="d3dmetal",
                       help="experimental alternative D3D12 renderer for probe or comparison")


def graphics_overrides(parser, args):
    graphics_action = args.action in ("play", "prepare", "prepare-pipelines")
    if not graphics_action and args.action != "probe" and (args.metal_mode or args.backend != "d3dmetal"):
        parser.error("--metal-mode and --backend require play, prepare, prepare-pipelines or probe.")
    if not graphics_action and (args.upscaler or args.frame_generation):
        parser.error("--upscaler and --frame-generation require play, prepare or prepare-pipelines.")
    if args.upscaler == "metalfx":
        if args.backend != "d3dmetal" or args.resolution not in (None, "1280x720", "1920x1080"):
            parser.error("MetalFX requires D3DMetal with 1280x720 or 1920x1080 output.")
        if args.scaling_mode == "1/1":
            parser.error("MetalFX requires --scaling-mode 2/3.")
        args.resolution = args.resolution or "1920x1080"
        args.scaling_mode = "2/3"
    if args.frame_generation == "2x":
        if args.upscaler != "metalfx" or args.metal_mode == "3":
            parser.error("2x requires --upscaler metalfx and Metal 4.")
        args.metal_mode = "4"
    overrides = {}
    for name, key, _, _ in GRAPHICS_OPTIONS:
        value = getattr(args, name.replace("-", "_"))
        if value is not None:
            if args.action not in ("play", "prepare", "prepare-pipelines"):
                parser.error(f"--{name} requires play, prepare or prepare-pipelines.")
            overrides[key] = value
    if args.resolution and args.resolution != "1280x720":
        if args.scaling_mode == "1/1":
            parser.error("--scaling-mode 1/1 requires 1280x720. Use 2/3 for larger outputs.")
        overrides["LARP_SCALING_MODE"] = "2/3"
    return overrides


def apply_graphics(env, overrides, upscaler=None, generation=None):
    if not overrides and not upscaler and not generation:
        return
    # Explicit launcher options win over the shell values accepted by runtime().
    env.update(overrides)
    env.update(LARP_UPSCALER="off", LARP_FRAME_GENERATION="off", D3DM_ENABLE_METALFX="0")
    if upscaler == "metalfx":
        sr, fg = metalfx_features(env)
        if not sr or (generation == "2x" and not fg):
            raise ValueError("Required MetalFX feature or bridge is unavailable. Rebuild the Mac runtime or select Game.")
        # The presenter handles SDR output. A saved F10 HDR10 preference
        # would otherwise send PQ-encoded RGB10A2 to the SDR interpolator.
        env.update(LARP_MACOS_METALFX="1", D3DM_ENABLE_METALFX="1", LARP_UPSCALER="dlss",
                   LARP_UPSCALER_SCALE="0.66666667", LARP_FRAME_GENERATOR="dlss", LARP_SHARPENING="0",
                   LARP_FRAME_GENERATION=generation or "off", LARP_RR="off", LARP_HDR="off")
    settings = dict(LARP_PERF_OVERLAY="0", LARP_TEXTURE_DETAIL="settings.ini")
    settings.update(env)
    print("Mac graphics", *(f"{name}={settings[key]}" for name, key, _, _ in GRAPHICS_OPTIONS if key in settings),
          "upscaler=" + (upscaler or "game"), "frame-generation=" + (generation or "off"), flush=True)


def bridge_files(env):
    lib = Path(env["D3DMETAL_RUNTIME_DIR"]) / "wine"
    return (("x86_64-windows", "nvngx.dll", lib / "x86_64-windows/nvngx-on-metalfx.dll"),
            ("x86_64-unix", "nvngx.so", lib / "x86_64-unix/nvngx-on-metalfx.so"))


def metalfx_features(env):
    if not env.get("D3DMETAL_RUNTIME_DIR") or not all(src.is_file() for _, _, src in bridge_files(env)):
        return False, False
    try:
        flags = subprocess.check_output([ROOT/"target/macos/metal-probe", "--features"], timeout=6).split()
    except (OSError, subprocess.SubprocessError):
        return False, False
    sr = flags in ([b"1", b"0"], [b"1", b"1"])
    return sr, sr and flags[1] == b"1"


@contextmanager
def metalfx_bridge(ctx):
    # Adapted from mathiash98/vodka-macos f1fa732 (GPL-3.0-or-later).
    # Wine contains another nvngx.dll. Scope GPTK's aliases to this child.
    wine, state, env, compiler = ctx
    with tempfile.TemporaryDirectory(dir=state, prefix="metalfx-") as tmp:
        for group, name, src in bridge_files(env):
            folder = Path(tmp) / group
            folder.mkdir()
            (folder / name).symlink_to(src.resolve(strict=True))
        bindings = state / "bindings.ini"
        if not bindings.is_file():
            bindings = state / "bin/bindings.ini"
        active = dict(env, LARP_MNK_BINDINGS=windows(bindings), WINEDLLPATH=tmp + ":" + env["WINEDLLPATH"],
                      WINEDLLOVERRIDES="nvngx=b;" + env["WINEDLLOVERRIDES"])
        yield wine, state, active, compiler


def metalfx_status(path, generation):
    # A successful device query or handle alone does not prove any output.
    active = generated = sr_error = fg_error = False
    with path.open("rb") as lines:
        for line in lines:
            if b"MetalFX" not in line:
                continue
            active |= b"MetalFX upscale: first frame evaluated" in line
            generated |= b"MetalFX generated frame presented" in line
            sr_error |= (b"MetalFX upscale: switching to TAAU" in line or
                         b"MetalFX upscale: repeated failures" in line)
            fg_error |= b"MetalFX frame generation is off for the rest of the run" in line
    if sr_error or not active:
        return "METALFX_UPSCALE_FAILED"
    if generation == "2x" and (fg_error or not generated):
        return "METALFX_FG_FAILED"
    return None


@contextmanager
def exclusive_profile(state):
    # Do not replace the staged exe or occupy another game-sized working set.
    with (state / "session.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise ValueError("Another Puffin command is using this profile.") from None
        output = subprocess.check_output(["/bin/ps", "-axo", "comm="], text=True)
        if any(str(folder / name) in output.splitlines()
               for folder in (state / "bin", state / "bin/metalfx") for name in ("puffin.exe", LAZY_EXE)):
            raise ValueError("Puffin is already running in this profile.")
        yield


@contextmanager
def reference_profile(ctx, name):
    """Use an isolated copy of one local snapshot, keeping the normal shader cache."""
    wine, state, env, compiler = ctx
    if not name or name in (".", "..") or Path(name).name != name:
        raise ValueError("Use the name of a snapshot in local/backups.")
    # Opt in to reading a snapshot from a previous installation. All writes
    # stay in the temporary test profile under Puffin's own state directory.
    root = Path(os.environ.get("PUFFIN_REFERENCE_ROOT", state / "backups")).expanduser()
    if not root.is_absolute():
        raise ValueError("PUFFIN_REFERENCE_ROOT must be an absolute directory.")
    outside_source(root.resolve())
    source = root / name
    parts = ("saves", "storage", "settings.ini")
    if (source.is_symlink() or not (source/"saves").is_dir()
            or not (source/"storage").is_dir() or not (source/"settings.ini").is_file()
            or not any((source/"saves").rglob("manifest"))):
        raise ValueError("Expected a snapshot containing saves, storage and settings.ini.")
    with tempfile.TemporaryDirectory(dir=state, prefix="test-drive-") as scratch:
        data = Path(scratch)
        dest = data / TITLE_ID
        dest.mkdir()
        for part in parts:
            src = source / part
            if src.is_symlink() or any(p.is_symlink() for p in src.rglob("*")):
                raise ValueError("Reference saves cannot contain symbolic links.")
            if src.is_dir():
                shutil.copytree(src, dest / part)
            else:
                shutil.copy2(src, dest / part)
        print("Reference session. Changes to saves and settings are discarded on exit.", flush=True)
        yield wine, state, dict(env, LARP_DATA_DIR=windows(data)), compiler


def copy_prefix(source, dest, records, binary=False):
    """Copy complete history records. Never edit a cache file in place."""
    with source.open("rb") as src, dest.open("xb") as out:
        if binary:
            header = src.read(8)
            if len(header) != 8:
                raise ValueError("Missing pipeline list header.")
            out.write(header)
        for _ in range(records):
            if binary:
                size = src.read(4)
                length = int.from_bytes(size, "little")
                if len(size) != 4 or not 0 < length <= 16 << 20:
                    raise ValueError("Missing or invalid pipeline record.")
                data = src.read(length)
                if len(data) != length:
                    raise ValueError("Incomplete pipeline record.")
                out.write(size + data)
            else:
                line = src.readline(36)
                if not re.fullmatch(rb"[0-9a-fA-F]{32}\r?\n", line):
                    raise ValueError("Missing or invalid draw history record.")
                out.write(line)


@contextmanager
def pipeline_profile(ctx, counts):
    """Replay a fixed prefix. Shader translations and the driver's cache remain shared."""
    wine, state, env, compiler = ctx
    backend = "mullion" if env.get("LARP_MACOS_MULLION") == "1" else "d3dmetal"
    cache = cache_folder(state, env["LARP_D3DMETAL_VERSION"], env["D3DM_MTL4"], backend)
    source = cache / "pipelines"
    draws, masks, creations = counts
    if draws < 1 or masks < 0 or creations < 1:
        raise ValueError("Expected positive draw and creation counts and a nonnegative mask count.")
    with tempfile.TemporaryDirectory(dir=state, prefix="test-pipelines-") as scratch:
        root = Path(scratch)
        for name in ("dstorage", "images", "shaders"):
            if (cache / name).is_dir():
                (root / name).symlink_to(cache / name)
        dest = root / "pipelines"
        dest.mkdir()
        name = "created-shaders.bin"
        shutil.copyfile(source / name, dest / name)
        for file, n in (("drawn-pipelines.txt", draws), ("quad-pipelines.txt", masks),
                        ("created-pipelines.bin", creations)):
            if n:
                copy_prefix(source / file, dest / file, n, binary=file.endswith(".bin"))
        print(f"Temporary pipeline history with {draws} draws, {masks} masks and {creations} creations.",
              flush=True)
        yield wine, state, dict(env, LARP_CACHE_DIR=windows(root)), compiler


def run_windows(ctx, exe, *args, game=None, expect=None, timeout=120, reference=None, prefix=None):
    with exclusive_profile(ctx[1]):
        if game and ("--execute" in args or args[:1] == ("prepare-pipelines",)):
            check_lighting(ctx)
        with (reference_profile(ctx, reference) if reference is not None else nullcontext(ctx)) as active:
            with (pipeline_profile(active, prefix) if prefix is not None else nullcontext(active)) as launch:
                with (metalfx_bridge(launch) if launch[2].get("LARP_MACOS_METALFX") == "1"
                      else nullcontext(launch)) as staged:
                    return launch_windows(staged, exe, *args, game=game, expect=expect, timeout=timeout)


def verified_lighting(output):
    lines = output.splitlines()
    shapes = [(256, "2D"), (256, "2D + render target"), (256, "four mips"),
              (1024, "volume"), (384, "cube")]
    return lines.count(b"Packed lighting passed") == 1 and all(
        f"Lighting views: {pixels} sampled pixels matched ({shape})".encode() in lines
        for pixels, shape in shapes)


def check_lighting(ctx):
    # A driver can accept a cast list but return wrong values. Check the
    # exact Metal mode and D3DMetal runtime on every launch, in a separate
    # process with no title loaded. Never trust a caller-supplied success.
    env = ctx[2]
    env.pop("LARP_MACOS_LIGHTING_VIEWS", None)
    if os.getenv("LARP_MACOS_LIGHTING_VIEWS") == "0":
        return
    try:
        probe = runtime(True, mode=env.get("D3DM_MTL4"),
                        backend="mullion" if env.get("LARP_MACOS_MULLION") == "1" else "d3dmetal")
        probe[2]["LARP_MACOS_LIGHTING_VIEWS"] = "extended"
        output = run_windows(probe, ROOT/"target/macos/lighting-probe.exe",
                             expect=b"Packed lighting passed", timeout=25)
        if not verified_lighting(output):
            raise ValueError("Incomplete lighting results.")
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        print(f"Lighting check unavailable ({exc}). Using texture copies.", file=sys.stderr)
        return
    env["LARP_MACOS_LIGHTING_VIEWS"] = "extended"


def failure_details(path):
    """Summarize known failures without echoing title data or crash-report URLs."""
    fault, compiler, size = None, 0, 0
    with path.open("rb") as log:
        for line in log:
            if not fault and b"larp: unhandled exception " in line:
                fault = re.search(rb"unhandled exception (0x[0-9a-fA-F]{8})\b", line)
            compiler += b"XPC_ERROR_CONNECTION_INTERRUPTED" in line
            size += b"exceeds the maximum mesh size" in line
    details = []
    if fault:
        details.append(f"Unhandled exception {fault[1].decode('ascii')}.")
    for count, kind in ((compiler, "Metal compiler connection"), (size, "oversized mesh")):
        if count:
            details.append(f"Logged {count} {kind} error{'s' if count != 1 else ''}.")
    return " ".join(details)


def staged_name(exe, play, env):
    if (play and exe.name == "puffin.exe" and env.get("LARP_LAZY_PIPELINES") == "1"
            and os.getenv("PUFFIN_LAZY_CACHE", "1") == "1"):
        return LAZY_EXE
    return exe.name


def wait_for_play(result, sandbox, name, env, folder, log):
    """Accept one graceful close request while holding this Wine profile's session lock."""
    if os.getenv("PUFFIN_LAUNCHER_STDIN") != "1" or name not in ("puffin.exe", LAZY_EXE) or not sys.stdin:
        return result.wait()
    try:
        fd = sys.stdin.fileno()
        if not stat.S_ISFIFO(os.fstat(fd).st_mode):
            return result.wait()
        command = b"close\n"
        received = b""
        # A partial line must not block detection of a normal game exit.
        while result.poll() is None:
            if not select.select([fd], [], [], 0.25)[0]:
                continue
            data = os.read(fd, len(command) - len(received))
            if not data:
                break
            received += data
            if not command.startswith(received):
                print("Ignoring invalid launcher request.", file=sys.stderr)
                break
            if received != command:
                continue
            if result.poll() is None:
                # Without /F, Wine requests a window close. The game owns shutdown.
                close = subprocess.run([*sandbox, "taskkill", "/IM", name], cwd=folder, env=env,
                                       stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
                if close.returncode and result.poll() is None:
                    print("Close request failed. Close the game window to exit.", file=sys.stderr)
                    print("CLOSE_FAILED", flush=True)
            break
    except (OSError, ValueError) as exc:
        print(f"Launcher close unavailable ({exc}). Close the game window to exit.", file=sys.stderr)
        print("CLOSE_FAILED", flush=True)
    return result.wait()


def launch_windows(ctx, exe, *args, game=None, expect=None, timeout=120):
    wine, state, env, _ = ctx
    folder = state / "bin"
    if not exe.is_file():
        raise ValueError(f"Missing {exe.name}. Run ./start-macos.sh build first.")
    play = game is not None and "--execute" in args
    name = staged_name(exe, play or args[:1] == ("prepare-pipelines",), env)
    if env.get("LARP_MACOS_METALFX") == "1":
        # GPTK discovers enabled features from empty names at device creation.
        # Isolate them from the default path and never replace a real DLL.
        folder /= "metalfx"
        check_output_directory(folder)
        folder.mkdir(exist_ok=True)
        for marker in ("nvngx_dlss.dll", "nvngx_dlssg.dll"):
            path = folder / marker
            if not path.exists() and not path.is_symlink():
                path.touch(exist_ok=False)
            if path.is_symlink() or not path.is_file() or path.stat().st_size:
                raise ValueError(f"Unexpected MetalFX marker in the staging directory: {marker}")
    for src, dest in ((exe, folder / name), (TOOLS/"d3dcompiler_47.dll", folder/"d3dcompiler_47.dll")):
        if not dest.is_file() or setup.digest(dest) != setup.digest(src):
            shutil.copy2(src, dest)
    package = game.parent if game else ROOT
    sandbox = ["/usr/bin/sandbox-exec", "-D", f"SOURCE={ROOT}", "-D", f"PACKAGE={package}",
               "-p", PRIVATE, wine]
    launch = [*sandbox, folder / name, *args]
    # Reserve the launcher pipe for this process, including during the lighting probe.
    stdin = subprocess.DEVNULL if os.getenv("PUFFIN_LAUNCHER_STDIN") == "1" else None
    play_log = None
    if play:
        log_folder = state / "logs"
        check_output_directory(log_folder)
        log_folder.mkdir(exist_ok=True)
        with tempfile.NamedTemporaryFile(prefix="play-", suffix=".log", dir=log_folder, delete=False) as log:
            play_log = Path(log.name)
            print(f"Private test log: {play_log}", flush=True)
            profile = os.getenv("PUFFIN_PROFILE_MEMORY") == "1"
            sampler = ROOT / "target/macos/memory"
            if profile:
                if not sampler.is_file():
                    raise ValueError("Run ./start-macos.sh build before profiling memory.")
                env = dict(env, LARP_MEM_LOG="1", LARP_HITCH_MS="1")
            with subprocess.Popen(launch, env=env, cwd=folder, stdin=stdin, stdout=log,
                                  stderr=subprocess.STDOUT) as result:
                if profile:
                    path = play_log.with_suffix(".csv")
                    print(f"Private memory samples: {path}", flush=True)
                    with path.open("xb") as samples, subprocess.Popen(
                            [sampler, str(result.pid)], stdin=stdin, stdout=samples) as monitor:
                        wait_for_play(result, sandbox, name, env, folder, log)
                        if monitor.wait():
                            print("Memory monitor failed.", file=sys.stderr)
                else:
                    wait_for_play(result, sandbox, name, env, folder, log)
    else:
        result = subprocess.run(launch, env=env, cwd=folder, timeout=timeout, stdin=stdin,
                                stdout=subprocess.PIPE if expect else None)
    if expect:
        sys.stdout.buffer.write(result.stdout)
        sys.stdout.flush()
    if result.returncode:
        message = f"{exe.name} exited with code {result.returncode}."
        if play_log:
            details = failure_details(play_log)
            if details:
                message += f" {details}"
            message += f"\nSee the private log at {play_log}"
        raise ValueError(message)
    if play_log and env.get("LARP_MACOS_METALFX") == "1":
        issue = metalfx_status(play_log, env["LARP_FRAME_GENERATION"])
        if issue:
            print(issue, flush=True)
    if expect == b"test result: ok." and not re.search(rb"test result: ok\. [1-9]\d* passed", result.stdout):
        raise ValueError(f"No passing tests for {exe.name} {args}")
    if expect and expect not in result.stdout:
        raise ValueError(f"{exe.name} did not report {expect!r}")
    return result.stdout


def native_probe():
    dest = ROOT / "target/macos/metal-probe"
    dest.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["/usr/bin/clang", "-Wall", "-Wextra", "-fobjc-arc", "-framework", "Metal",
                    "-framework", "MetalFX", "-framework", "Foundation",
                    MAC / "metal-probe.m", "-o", dest], check=True)
    subprocess.run([dest], check=True, timeout=30)


def benchmark_metalfx():
    """Compare synthetic GPU work on Darwin and through D3DMetal, with no game loaded."""
    synthetic = runtime(True, mode="1")
    state = HOME / "local"
    check_output_directory(state)
    state.mkdir(parents=True, exist_ok=True)
    with exclusive_profile(state):
        dest = ROOT / "target/macos"
        dest.mkdir(parents=True, exist_ok=True)
        native, translated = dest/"metal-direct", dest/"metalfx-probe.exe"
        flags = ["-O2", "-Wall", "-Wextra", "-Werror"]
        subprocess.run(["/usr/bin/clang", *flags, "-fobjc-arc", "-mmacosx-version-min=26.0",
                        "-framework", "Metal", "-framework", "MetalFX", "-framework", "Foundation",
                        MAC/"metal-direct.m", "-o", native], check=True)
        subprocess.run(["x86_64-w64-mingw32-clang", *flags, MAC/"metalfx-probe.c",
                        "-o", translated, "-ld3d12", "-ldxgi"], check=True)
        if not all(src.is_file() for _, _, src in bridge_files(synthetic[2])):
            raise ValueError("Missing GPTK MetalFX bridge. Run ./start-macos.sh setup.")
        synthetic[2].update(LARP_MACOS_METALFX="1", D3DM_ENABLE_METALFX="1")
        print("Native Metal, no swap chain", flush=True)
        subprocess.run([native], check=True, timeout=90)
        print("D3DMetal, no swap chain", flush=True)
        run_windows(synthetic, translated, timeout=90)


def benchmark_draws():
    """Render one procedural tile grid with native Metal and each D3D12 driver."""
    state = HOME / "local"
    check_output_directory(state)
    state.mkdir(parents=True, exist_ok=True)
    with exclusive_profile(state):
        dest = ROOT / "target/macos"
        dest.mkdir(parents=True, exist_ok=True)
        native, translated = dest/"draw-direct", dest/"draw-probe.exe"
        flags = ["-O2", "-Wall", "-Wextra", "-Werror"]
        subprocess.run(["/usr/bin/clang", *flags, "-fobjc-arc", "-framework", "Metal", "-framework", "Foundation",
                        MAC/"draw-direct.m", "-o", native], check=True)
        subprocess.run(["x86_64-w64-mingw32-clang", *flags, MAC/"draw-probe.c",
                        "-o", translated, "-ld3d12", "-ldxgi", "-ld3dcompiler_47"], check=True)
        print("Native Metal, no swap chain", flush=True)
        subprocess.run([native], check=True, timeout=90)
        failed = []
        for backend in ("d3dmetal", "mullion"):
            for mode in ("0", "1"):
                try:
                    ctx = runtime(True, mode=mode, backend=backend)
                    run_windows(ctx, translated, timeout=90)
                except (ValueError, OSError, subprocess.SubprocessError) as exc:
                    failed.append(f"{backend} mode {mode} ({exc})")
        if failed:
            raise ValueError("Draw checks failed for " + ", ".join(failed))


def run_tests(ctx, splits=None):
    # The synthetic SDR test must exercise the shader even when play has
    # been configured for a comparison with the unfiltered scene.
    ctx[2]["LARP_MACOS_DESPECKLE"] = "1"
    filters = {
        "larp_core": [()],
        "larp_pipeline": [("cache::tests::",)],
        "larp_shader": [()],
        "larp_loader": [("rosetta::", "startup_image_", "prepare::tests::")],
        "larp_hle": [("quick_start::tests", "layout_script_waits", "metalfx_"), ("macos_poll_keeps",), ("macos_clip_skips",),
                     ("macos_mouse_move_requires_captured_gameplay", "dstorage_workers_are_capped",
                      "two_workers_cannot_starve"),
                     ("refocus_between_polls",), ("only_a_successful_current_pad_read",),
                     ("modules::gameinput::taps::tests",), ("slow_camera_ticks_still_receive_recent_motion",),
                     ("render_field_overrides",),
                     ("worker_priority_", "failed_primary_spawns", "last_busy_primary", "burst_workers_stay_idle",
                      "closing_menu_filters_only", "cold_bcpack_file_requests"),
                     ("live_view_joins_default",), ("xmem::placeholder_tests::wine_sentinel", "--include-ignored")],
        "larp_gpu": [("metal_wide_", "mesh_prune::tests", "--include-ignored"), ("portable_layout_on_wine_and_radeon", "metalfx_", "dlssfg::tests"),
                     ("heaps::tests", "ownedslab::tests", "poolheap::", "mips::read_pool_tests",
                      "live_stream_", "streamed::tests", "mac_texture_reclaim",
                      "the_environment_leaves_out_runtime_knobs"),
                     ("cardmem::tests", "metal_preload::tests", "selective_history_replays", "listed_quad_key_",
                      "phase_wait_includes_listing", "drawn_samples_do_not_allow_unseen",
                      "replay_and_title_creation_share", "runtime_changes_reuse_entries",
                      "runtime_knobs_never_name", "selected_replay_keeps_only", "list::thin::scheduler_tests",
                      "selective_startup_keeps", "pso_hint_", "metal_late::tests", "scan_uses_metadata_and_load",
                      "deferred_recording_pins_com_objects_until_drop", "ranked_preparation_", "dual_source"),
                     ("metal_histogram_clear", "element_12_alias_lines", "staging::tests", "heapfeed::staged_tests",
                      "heapfeed::direct::tests", "compaction_wakes_past", "heap_scans_require_pressure", "contended_trim_leaves",
                      "compaction_keeps_the_submitted", "auto_category_target_only_lowers"),
                     ("shadow_lookup_and_manifest_use_only_the_selected_variant",),
                     ("rt::compaction_tests::",), ("rt::oversized_blas_",), ("rt::dedicated_storage_",),
                     ("rt::build_batch_tests::",), ("metal_workers_park",), ("mac_lighting_views_",),
                     ("metal_cache_separates",), ("host::cardwait::tests",), ("host::metal_tests", "--ignored")],
    }
    command = ["cargo", "test", "--locked", "--profile", "macdev", "--target", TARGET,
               "--no-run", "--lib", "--message-format=json-render-diagnostics"]
    for name in filters:
        command.extend(("-p", name.replace("_", "-")))
    command.extend(("-p", "larp", "--bin", "puffin"))
    filters["puffin"] = [("prepare_pipelines_accepts_the_mac_runner_arguments",)]
    build_env = dict(os.environ, DXC_LIB=str(ctx[3]), ROSETTA_ADVERTISE_AVX="1")
    build_env.setdefault("DXC", str(ROOT / "target/macos/dxc-d3dmetal"))
    binaries = {}
    for line in subprocess.check_output(command, env=build_env).splitlines():
        event = json.loads(line)
        if event.get("executable") and event["profile"]["test"]:
            binaries[event["target"]["name"]] = Path(event["executable"])
    for name, cases in filters.items():
        for case in cases:
            run_windows(ctx, binaries[name], "--test-threads=1", *case, expect=b"test result: ok.")
    if splits:
        # A separate test process reads the append-only gameplay catalogs.
        # Use the gameplay lock while taking the sample. No title is launched.
        wine, state, env, compiler = ctx
        local = HOME / "local"
        catalog = cache_folder(local, env["LARP_D3DMETAL_VERSION"], env["D3DM_MTL4"]) / "pipelines"
        if not (catalog / "drawn-pipelines.txt").is_file():
            raise ValueError("No gameplay pipeline history for this Metal mode.")
        env = dict(env, LARP_TEST_PSO_CACHE=windows(catalog), LARP_TEST_PSO_HISTORY=windows(catalog),
                   LARP_TEST_PSO_SPLITS=splits)
        with exclusive_profile(local):
            run_windows((wine, state, env, compiler), binaries["larp_gpu"],
                        "metal_preload::tests::chronological_history", "--ignored", "--nocapture",
                        "--test-threads=1", expect=b"test result: ok.", timeout=None)


def launcher_info(game):
    """Check the same local files as Play. No Wine process or game code runs."""
    from contextlib import redirect_stdout
    if not (OUT / "puffin.exe").is_file():
        raise ValueError("Build the Mac runtime with ./start-macos.sh build first.")
    location = title(game)
    with redirect_stdout(sys.stderr):
        _, state, env, _ = runtime(False)
    sr, fg = metalfx_features(env)
    def has_history(mode):
        return (cache_folder(state, env["LARP_D3DMETAL_VERSION"], mode) / "pipelines/drawn-pipelines.txt").is_file()
    print(json.dumps({"gameDir": str(location.parent), "driver": env["LARP_D3DMETAL_VERSION"],
                      "hasHistory": has_history(env["D3DM_MTL4"]),
                      "hasHistory3": has_history("0"), "hasHistory4": has_history("1"),
                      "metalfx": sr, "metalfxFg": fg}))


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     epilog="Build the native Mac app with ./start-macos.sh build-launcher "
                                            "and open it with ./start-macos.sh launcher [--reference-save NAME].")
    parser.add_argument("action", choices=("setup", "native", "check", "build", "probe", "benchmark-metalfx",
                                           "benchmark-draws", "test",
                                          "smoke", "config", "inspect", "bind", "prepare", "prepare-pipelines",
                                          "launcher-info", "play"))
    parser.add_argument("game", nargs="?", help="local game directory or title executable")
    parser.add_argument("--reference-save", metavar="NAME",
                        help="play from a snapshot in local/backups or PUFFIN_REFERENCE_ROOT and discard progress on exit")
    parser.add_argument("--input-script", metavar="FILE", type=Path,
                        help="play a timed gamepad script during a reference session")
    parser.add_argument("--pipeline-prefix", type=int, nargs=3, metavar=("DRAWS", "MASKS", "CREATIONS"),
                        help="temporary history for a reference run or offline pipeline preparation")
    parser.add_argument("--limit", type=int, help="ranked offline pipeline budget (1 to 8192)")
    parser.add_argument("--dual-source", action="store_true",
                        help="warm only compatible dual-source blend variants of observed graphics states (experimental)")
    parser.add_argument("--prediction-splits", metavar="TRAIN:END:CREATIONS,...",
                        help="also test coverage using intervals of local pipeline history")
    add_graphics_options(parser)
    args = parser.parse_args()
    graphics = graphics_overrides(parser, args)
    action = args.action
    game_action = action in ("inspect", "bind", "prepare", "prepare-pipelines", "play")
    if args.prediction_splits is not None and (
            action != "test" or not re.fullmatch(r"[0-9]+:[0-9]+:[0-9]+(?:,[0-9]+:[0-9]+:[0-9]+)*",
                                                 args.prediction_splits)):
        parser.error("--prediction-splits requires test and comma-separated TRAIN:END:CREATIONS triples.")
    if args.limit is not None and (action != "prepare-pipelines" or not 1 <= args.limit <= 8192):
        parser.error("--limit requires prepare-pipelines and a count between 1 and 8192.")
    if args.dual_source and action != "prepare-pipelines":
        parser.error("--dual-source requires prepare-pipelines.")
    if args.pipeline_prefix and not (args.reference_save or action == "prepare-pipelines"):
        parser.error("--pipeline-prefix requires play --reference-save or prepare-pipelines.")
    if args.game and not game_action and action != "launcher-info":
        parser.error("This action does not use a game.")
    if args.reference_save is not None and action != "play":
        parser.error("--reference-save only applies to play.")
    if args.input_script is not None and not args.reference_save:
        parser.error("--input-script requires play --reference-save.")
    if action == "play" and args.backend == "mullion":
        print("Mullion is experimental. Known pipeline failures and crashes entering the world. "
              "Use a disposable --reference-save for measurements.", file=sys.stderr)
    check_output_directory(TOOLS)
    check_output_directory(HOME)
    if action == "launcher-info":
        launcher_info(args.game)
        return
    if action == "setup":
        setup.install(TOOLS)
        return
    if action == "native":
        native_probe()
        return
    if action == "benchmark-metalfx":
        benchmark_metalfx()
        return
    if action == "benchmark-draws":
        benchmark_draws()
        return
    game = title(args.game) if game_action else None
    mode = {"3": "0", "4": "1", None: None}[args.metal_mode]
    ctx = runtime(action in ("probe", "test", "smoke"), mode=mode, backend=args.backend)
    apply_graphics(ctx[2], graphics, args.upscaler, args.frame_generation)
    if args.input_script is not None:
        script = (CALLER / args.input_script.expanduser()).resolve()
        if not script.is_file():
            parser.error("Expected an input script file.")
        ctx[2]["LARP_INPUT_SCRIPT"] = windows(script)
    if action == "build":
        subprocess.run([MAC/"build.sh"], env=dict(os.environ, DXC_LIB=str(ctx[3])), check=True)
    elif action == "check":
        subprocess.run(["/usr/bin/arch", "-x86_64", "/usr/bin/true"], check=True)
        for cmd in ("cargo", "x86_64-w64-mingw32-clang"):
            subprocess.run([cmd, "--version"], check=True)
        print("Files and toolchain checked. Use probe for GPU and CPU tests.")
    elif action == "probe":
        native_probe()
        probe = ROOT / "target/macos/probe.exe"
        subprocess.run(["x86_64-w64-mingw32-clang", "-Wall", "-Wextra", "-Werror", "-O2",
                        MAC/"probe.c", "-o", probe, "-ld3d12", "-ldxgi"], check=True)
        run_windows(ctx, probe, expect=b"D3D12 copy, fence and readback passed")
    elif action == "test":
        run_tests(ctx, args.prediction_splits)
    elif action == "smoke":
        with exclusive_profile(ctx[1]):
            shutil.copy2(ROOT/"target/fixtures"/TARGET/"release/stand-in.exe", ctx[1]/"bin/stand-in.exe")
            launch_windows(ctx, OUT/"examples/mac_smoke.exe", expect=b"stand-in title: ok")
    elif action == "config":
        run_windows(ctx, OUT/"puffin.exe", "config")
    else:
        if action == "prepare":
            params = ["prepare-shaders", windows(game.parent), "--jobs", "3"]
        elif action == "prepare-pipelines":
            params = ["prepare-pipelines", windows(game.parent), "--limit", str(args.limit or 2048)]
            if args.dual_source:
                params.append("--dual-source")
        elif action == "inspect":
            params = ["inspect", windows(game)]
        else:
            params = ["run", windows(game), "--console", "series-s"]
            if action == "play":
                # The category target sets detail caps during streaming. Leave
                # the native pool available for required loads across cuts.
                params.extend(["--stream-budget", "2304", "--card-budget", "7168", "--execute"])
        run_windows(ctx, OUT/"puffin.exe", *params, game=game,
                    timeout=None if action in ("play", "prepare", "prepare-pipelines") else 180,
                    reference=args.reference_save, prefix=args.pipeline_prefix)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        sys.exit(f"Puffin: {exc}")
