//! The Pascal engine has its own D3D12 loader, mesh conversion tools and
//! shader set. Never copy these into the directory containing puffin.exe.
use crate::{
    config::{self, Config, GAME_EXE},
    process::Kind,
};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) const EXE: &str = "puffin-legacy.exe";
const FILES: &[&str] = &[
    "d3d12.dll",
    "D3D12/D3D12Core.dll",
    "meshemu/tools/dxcompiler.dll",
    "meshemu/tools/meshemu-conv.exe",
    "fsr/amd_fidelityfx_loader_dx12.dll",
    "fsr/amd_fidelityfx_upscaler_dx12.dll",
    "ambient.txt",
    "controls-qwerty.ini",
];

pub(crate) fn legacy_core(original: &Path) -> Result<PathBuf> {
    super::check_path("larpExe", original)?;
    let root = original.with_file_name("legacy");
    let exe = root.join(EXE);
    config::validate_path("larpExe", &exe).context(
        "Legacy requires legacy/puffin-legacy.exe. Install the complete Legacy package.",
    )?;
    ensure!(exe.metadata()?.len() > 0, "Legacy executable is empty. Reinstall the complete Legacy package.");
    let optimized = original.with_file_name("puffin-optimized.exe");
    ensure!(
        !same_file::is_same_file(&exe, original)?
            && (!optimized.is_file() || !same_file::is_same_file(&exe, optimized)?),
        "Legacy must have its own executable."
    );
    for file in FILES {
        ensure!(
            root.join(file)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() > 0),
            "Missing or empty legacy/{file}. Reinstall the complete Legacy package."
        );
    }
    ensure!(
        fs::read_dir(root.join("shader-replace")).is_ok_and(|entries| entries.flatten().any(|e| {
            e.path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dxil"))
                && e.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
        })),
        "Missing Legacy shaders. Reinstall the complete Legacy package."
    );
    Ok(exe)
}

// Bindings are editable in F10. Keep the user's file across installer upgrades.
fn controls(root: &Path, data: &Path) -> Result<PathBuf> {
    let path = data.join("legacy-controls.ini");
    if !path.try_exists()? {
        fs::create_dir_all(data)?;
        let mut file = tempfile::NamedTempFile::new_in(data)?;
        std::io::copy(
            &mut fs::File::open(root.join("controls-qwerty.ini"))?,
            &mut file,
        )?;
        if let Err(err) = file.persist_noclobber(&path)
            && err.error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(err.into());
        }
    }
    config::validate_path("bindings", &path)?;
    Ok(path)
}

pub(crate) fn legacy_command(
    mut child: Command,
    config: &Config,
    root: &Path,
    kind: Kind,
) -> Result<Command> {
    ensure!(kind == Kind::Play, "Legacy only supports Play.");
    let paths = &config.paths;
    ensure!(
        root.join(EXE) == paths.larp_exe,
        "Incorrect Legacy runtime directory."
    );
    config::validate_path("gameDir", &paths.game_dir)?;
    let data = config::data_dir(&paths.data_dir)?;
    let shaders = config::writable_dir(&paths.cache_dir.join("shaders"))?;
    let pipelines = config::writable_dir(&paths.cache_dir.join("pipelines"))?;
    fs::create_dir_all(shaders).context("Creating Legacy shader cache")?;
    fs::create_dir_all(&pipelines).context("Creating Legacy pipeline cache")?;
    let game = paths.game_dir.join(GAME_EXE);
    child
        .arg("run")
        .arg(&game)
        .args(["--console", "series-s", "--execute"])
        .env("LARP_ROOT", root)
        .env("LARP_GAME_DIR", &paths.game_dir)
        .env("LARP_GAME_EXE", &game)
        .env("LARP_DATA_DIR", &data)
        .env("LARP_CACHE_DIR", &paths.cache_dir)
        .env("LARP_PIPELINE_CACHE_DIR", pipelines)
        .env("LARP_SHADER_REPLACE", root.join("shader-replace"))
        .env("LARP_CONTROLS_INI", controls(root, &data)?)
        .env("LARP_FSR_PATH", root.join("fsr"))
        .env("LARP_AMBIENT_LIVE", root.join("ambient.txt"))
        .env(
            "LARP_PERF_OVERLAY",
            if config.launch.perf_overlay { "1" } else { "0" },
        )
        // 720p output can crash during initialisation. Scale internally instead.
        .env("LARP_RESOLUTION", "1920x1080")
        .env("LARP_DISPLAY_MODE", "borderless")
        .env("LARP_UPSCALER", "fsr")
        .env("LARP_UPSCALER_SCALE", "performance")
        .env("LARP_SHARPENING", "0.5")
        .env("LARP_FRAME_GENERATION", "off")
        .env("LARP_REFLEX", "off")
        .env("LARP_NO_MODS", "1")
        .env("LARP_RT_MISS", "1")
        .env("LARP_AMBIENT", "0.8")
        .env("LARP_AMBIENT_ASIDE", "1")
        // These three indirect-light shaders access unavailable ray structures.
        // Keep mesh drawing and the normal completion waits enabled.
        .env(
            "LARP_SKIP_PIPELINES",
            "f22a76fcb967ee59,b58eb3ca6ee46427,f607780aa8e502d0",
        )
        .env("LARP_PRELOAD_THREADS", "2")
        .env("LARP_PRELOAD_THREADS_MENU", "3")
        .env("LARP_SUBRENDER_WORKERS", "5")
        .env("LARP_PIPELINE_WAIT_MS", "0")
        .env("LARP_QUAD_VARIANT_WAIT", "1")
        .env("LARP_LAZY_PIPELINES", "1")
        .env("LARP_KEEP_GRAPHICS_PIPELINES", "0")
        .env("LARP_KEEP_DRAWN_PIPELINES", "1")
        .env("LARP_WARM_MANIFEST", "0");
    Ok(child)
}
