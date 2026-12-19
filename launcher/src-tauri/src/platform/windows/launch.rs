use std::process::Command;
pub fn command(path: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

use crate::{
    config::{Config, GAME_EXE},
    process::Kind,
};
use anyhow::Result;
use std::{ffi::OsStr, path::Path};
pub(crate) struct LaunchContext;
impl LaunchContext {
    pub(crate) fn new(config: &mut Config, kind: Kind) -> Result<Self> {
        use crate::config::EngineBuild;
        anyhow::ensure!(
            config.launch.engine_build != EngineBuild::Legacy || kind == Kind::Play,
            "Legacy prepares its own shaders during Play and has no separate NVIDIA profile."
        );
        // Only the runner's private copy is resolved. Legacy has no separate
        // preparation mode. The regular engines share the preparation contract.
        config.paths.larp_exe = super::selected_core(config)?;
        match config.launch.engine_build {
            EngineBuild::Original => {}
            EngineBuild::Optimized => config.paths.cache_dir.push("optimized"),
            EngineBuild::Legacy => config.paths.cache_dir.push("legacy"),
        }
        Ok(Self)
    }
    pub(crate) fn child(&self, c: &Config, root: &Path, _: Kind) -> Command {
        let mut cmd = command(&c.paths.larp_exe);
        cmd.current_dir(root);
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy().to_ascii_uppercase();
            // Legacy has its own option set. No inherited plugin, shader, cache
            // or draw-skipping flags from either of the regular engines.
            if crate::process::is_managed_larp_env(&name)
                || (c.launch.engine_build == crate::config::EngineBuild::Legacy && name.starts_with("LARP_"))
            {
                cmd.env_remove(key);
            }
        }
        cmd
    }
    pub(crate) fn inherited(&self, _: &str) -> Option<&OsStr> {
        None
    }
    pub(crate) fn play(&self, cmd: &mut Command, c: &Config) {
        cmd.arg("run")
            .arg(c.paths.game_dir.join(GAME_EXE))
            .arg("--execute");
    }
    pub(crate) fn preflight(&self, _: &Command, _: bool) -> Result<String> {
        Ok(String::new())
    }
}
pub(crate) fn prepare(cmd: &mut Command, c: &Config, translate: bool) {
    cmd.arg(if translate {
        "translate"
    } else {
        "prepare-shaders"
    })
    .arg(&c.paths.game_dir);
}
pub(crate) fn validate_runtime(_: &Path) -> Result<()> {
    Ok(())
}

pub(crate) struct RunningChild {
    pub(crate) child: std::process::Child,
}
impl RunningChild {
    pub(crate) fn spawn(
        cmd: Command,
        installation: &mut crate::instance::Installation,
    ) -> Result<Self> {
        use anyhow::Context;
        Ok(Self {
            child: installation.spawn(cmd).context("Starting puffin.exe")?,
        })
    }
    pub(crate) fn poll(&mut self, cancel: bool) -> Result<Option<std::process::ExitStatus>> {
        if cancel && self.child.try_wait()?.is_none() {
            self.child.kill()?;
        }
        Ok(self.child.try_wait()?)
    }
}

impl LaunchContext {
    pub(crate) fn settings_changes(
        &self,
        _: &Config,
        changes: crate::settings::Values,
    ) -> crate::settings::Values {
        changes
    }
    pub(crate) fn warp(&self) -> Option<std::ffi::OsString> {
        std::env::var_os("LARP_WARP")
    }
    pub(crate) fn mouse_override(&self) -> Option<std::ffi::OsString> {
        std::env::var_os("LARP_MOUSE_RAW_THREAD")
    }
}
