//! A separate, single-purpose process. No title path, input script, storage
//! cache, window, plugin loading, pipeline workers or launch settings writes.
use super::d3d12x;
use anyhow::{Context, Result, ensure};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn separate(root: &Path, other: &Path) -> Result<()> {
    if !other.try_exists()? {
        return Ok(());
    }
    let other = other.canonicalize()?;
    ensure!(
        !root.starts_with(&other) && !other.starts_with(root),
        "private copy overlaps protected location {}",
        other.display()
    );
    Ok(())
}

fn normal(path: &Path) -> Result<fs::Metadata> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.file_attributes() & 0x400 == 0 && (meta.is_dir() || meta.is_file()),
        "refusing reparse point or special file {}",
        path.display()
    );
    Ok(meta)
}

fn check_cache(cache: &Path, settings: &Path, pack: &Path) -> Result<()> {
    let cfg = larp_core::Config::load()?;
    ensure!(
        cache.is_absolute()
            && env::var_os("LARP_CACHE_DIR").as_deref() == Some(cache.as_os_str())
            && cfg.cache_dir == cache
            && cache.is_dir(),
        "set LARP_CACHE_DIR to the same absolute private cache path"
    );
    larp_core::ensure_outside_repo(cache)?;
    for ancestor in cache.ancestors() {
        normal(ancestor)?;
    }
    let root = cache.canonicalize()?;
    let stage = env::current_exe()?
        .parent()
        .context("missing executable folder")?
        .to_owned();
    for other in [settings, pack, &stage, &cfg.data_dir]
        .into_iter()
        .chain(cfg.game_dir.as_deref())
    {
        separate(&root, other)?;
    }
    for key in ["LOCALAPPDATA", "APPDATA", "XDG_CACHE_HOME", "XDG_DATA_HOME"] {
        if let Some(base) = env::var_os(key).filter(|p| !p.is_empty()) {
            for name in ["larp", "Puffin"] {
                separate(&root, &PathBuf::from(&base).join(name))?;
            }
        }
    }
    // The writers create temporary siblings and rename whole entries. Never
    // follow an existing redirected shard or touch a prior warm manifest.
    for child in ["shaders", "pipelines", "pipelines/blobs"] {
        ensure!(
            normal(&cache.join(child))?.is_dir(),
            "missing copied {child}"
        );
    }
    for child in ["shaders", "pipelines"] {
        for entry in walkdir::WalkDir::new(cache.join(child)).follow_links(false) {
            let entry = entry?;
            let meta = normal(entry.path())?;
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            ensure!(
                entry.depth() <= 3
                    && !name.starts_with("warm-manifest")
                    && !name.ends_with(".tmp")
                    && (!meta.is_file() || meta.len() <= 512 << 20),
                "use a fresh cache copy without warm manifests, temporary or oversized files"
            );
        }
    }
    Ok(())
}

pub fn prepare_history(
    cache: PathBuf,
    settings: PathBuf,
    warm: bool,
    jobs: usize,
    limit: Option<usize>,
) -> Result<()> {
    ensure!(
        !larp_core::host::on_wine(),
        "history preparation requires native Windows"
    );
    let pack = PathBuf::from(
        env::var_os("LARP_SHADER_REPLACE").context("set LARP_SHADER_REPLACE to the staged pack")?,
    );
    ensure!(
        pack.is_absolute() && normal(&pack)?.is_dir(),
        "use an absolute staged shader folder"
    );
    ensure!(
        settings.is_absolute()
            && normal(&settings)?.is_file()
            && settings.metadata()?.len() <= 1 << 20,
        "expected an absolute copied settings file"
    );
    check_cache(&cache, &settings, &pack)?;
    let text = fs::read_to_string(&settings)?;
    ensure!(
        !text.trim().is_empty() && !text.contains('\0'),
        "invalid settings file"
    );
    larp_hle::settings::prepare_screen_effects(&settings);
    ensure!(
        fs::read_to_string(&settings)? == text,
        "settings changed during setup"
    );
    d3d12x::shader_replace::open().map_err(anyhow::Error::msg)?;
    println!(
        "history inputs cache={} pack={} settings_blake3={}",
        cache.display(),
        pack.display(),
        blake3::hash(text.as_bytes())
    );
    larp_gpu::pipeline::prepare_history(&cache, warm, jobs, limit)
}
