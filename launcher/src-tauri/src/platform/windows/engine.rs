//! The saved path always names the regular core, including in multi-engine packages.
use crate::config::{self, Config, EngineBuild};
use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};

const OPTIMIZED: &str = "puffin-optimized.exe";

pub(super) fn check_original(path: &Path) -> Result<()> {
    let reserved = |p: &Path| p.file_name().is_some_and(|n| {
        n.eq_ignore_ascii_case(OPTIMIZED) || n.eq_ignore_ascii_case(super::legacy::EXE)
    });
    ensure!(
        !reserved(path) && !path.canonicalize().is_ok_and(|p| reserved(&p)),
        "Select puffin.exe in Folders and choose the engine on the Play page."
    );
    Ok(())
}

pub(crate) fn optimized_core(original: &Path) -> Result<PathBuf> {
    super::check_path("larpExe", original)?;
    let optimized = original.with_file_name(OPTIMIZED);
    config::validate_path("larpExe", &optimized)
        .context("Optimized requires puffin-optimized.exe beside the original core. Extract both builds or choose Original.")?;
    ensure!(
        !same_file::is_same_file(&optimized, original)?,
        "Both builds point to the same executable. Extract the complete dual build."
    );
    Ok(optimized)
}

pub(crate) fn selected_core(c: &Config) -> Result<PathBuf> {
    match c.launch.engine_build {
        EngineBuild::Original => {
            check_original(&c.paths.larp_exe)?;
            Ok(c.paths.larp_exe.clone())
        }
        EngineBuild::Optimized => optimized_core(&c.paths.larp_exe),
        EngineBuild::Legacy => super::legacy_core(&c.paths.larp_exe),
    }
}
