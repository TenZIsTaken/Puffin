pub(crate) mod lease;
pub(crate) mod instance;
pub(crate) mod shortcut;
mod desktop;
pub(crate) use desktop::{open, startup_error};
pub(crate) mod checks;
mod engine;
pub(crate) use engine::{optimized_core, selected_core};
mod legacy;
pub(crate) use legacy::{legacy_command, legacy_core};
mod launch;
mod pagefile;
mod paths;
mod profile;
pub(crate) use launch::*;
pub(crate) use profile::*;
mod hardware;
pub(crate) use hardware::detect;
pub(crate) use paths::*;

use crate::config::Config;
use anyhow::Result;
use std::path::Path;
pub(crate) fn ready(_: &Path) -> Result<()> {
    Ok(())
}
pub(crate) fn accept(_: &Path, _: bool) -> Result<Config> {
    anyhow::bail!("Linux settings import is unavailable")
}
pub(crate) fn dry_check(_: Config) -> Result<String> {
    anyhow::bail!("Linux setup is unavailable")
}
pub(crate) fn install_compiler(_: bool) -> Result<String> {
    anyhow::bail!("Linux compiler setup is unavailable")
}
pub(crate) fn host_facts(_: &Path, c: &Config, mut facts: super::Capabilities) -> super::Capabilities {
    facts.optimized_available = Some(optimized_core(&c.paths.larp_exe).is_ok());
    facts.legacy_available = Some(legacy_core(&c.paths.larp_exe).is_ok());
    facts.bundled_core = std::env::current_exe().ok()
        .and_then(|exe| Some(exe.parent()?.join("puffin.exe")))
        .filter(|path| optimized_core(path).is_ok() || legacy_core(path).is_ok());
    facts
}
