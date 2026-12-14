//! Native launcher for the Apple silicon preview. Keep Wine staging, title
//! verification, sandboxing, save isolation and locking in start-macos.sh.
use crate::{Reply, reply, settings};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio},
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent, async_runtime};

const DEFAULT_SIZE: &str = "1280x720";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Preferences {
    game_dir: Option<PathBuf>,
    resolution: String,
    scaling_mode: String,
    upscaler: String,
    frame_generation: String,
    metal_mode: u8,
    display_mode: String,
    frame_rate: u32,
    texture_detail: u8,
    motion_blur: bool,
    depth_of_field: bool,
    despeckle: bool,
    perf_overlay: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            game_dir: None,
            resolution: DEFAULT_SIZE.into(),
            scaling_mode: "1/1".into(),
            upscaler: "game".into(),
            frame_generation: "off".into(),
            metal_mode: 3,
            display_mode: "windowed".into(),
            frame_rate: 30,
            texture_detail: 0,
            motion_blur: false,
            depth_of_field: false,
            despeckle: true,
            perf_overlay: false,
        }
    }
}

fn sizes() -> Vec<String> {
    settings::title::TITLE_SIZES
        .iter()
        .rev()
        .map(|(w, h)| format!("{w}x{h}"))
        .collect()
}

fn check_game(path: Option<&Path>) -> Result<()> {
    if let Some(path) = path {
        ensure!(path.is_absolute(), "Choose a local game folder.");
    }
    Ok(())
}

impl Preferences {
    fn validate(&self) -> Result<()> {
        check_game(self.game_dir.as_deref())?;
        ensure!(
            sizes().contains(&self.resolution),
            "Unsupported output size."
        );
        ensure!(
            self.scaling_mode == "2/3"
                || (self.scaling_mode == "1/1" && self.resolution == DEFAULT_SIZE),
            "Native rendering requires 1280 × 720."
        );
        ensure!(matches!(self.metal_mode, 3 | 4), "Unsupported Metal mode.");
        ensure!(
            self.upscaler == "game"
                || (self.upscaler == "metalfx"
                    && matches!(self.resolution.as_str(), DEFAULT_SIZE | "1920x1080")
                    && self.scaling_mode == "2/3"),
            "MetalFX upscaling requires 1280 × 720 or 1920 × 1080 output at two-thirds scale."
        );
        ensure!(
            self.frame_generation == "off"
                || (self.frame_generation == "2x"
                    && self.upscaler == "metalfx"
                    && self.metal_mode == 4),
            "2× frame generation requires MetalFX upscaling and Metal 4."
        );
        ensure!(
            matches!(self.display_mode.as_str(), "windowed" | "borderless"),
            "Unsupported window mode."
        );
        ensure!(
            matches!(self.frame_rate, 20 | 30 | 40 | 60),
            "Unsupported frame rate."
        );
        ensure!(self.texture_detail <= 2, "Unsupported texture detail.");
        Ok(())
    }

    fn apply(&self, command: &mut Command) -> Result<()> {
        self.validate()?;
        if let Some(path) = &self.game_dir {
            command.arg(path);
        }
        let on = |b| if b { "on" } else { "off" };
        let bit = |b| if b { "1" } else { "0" };
        command.args([
            "--resolution",
            &self.resolution,
            "--scaling-mode",
            &self.scaling_mode,
            "--upscaler",
            &self.upscaler,
            "--frame-generation",
            &self.frame_generation,
            "--metal-mode",
            &self.metal_mode.to_string(),
            "--display-mode",
            &self.display_mode,
            "--frame-rate",
            &self.frame_rate.to_string(),
            "--texture-detail",
            &self.texture_detail.to_string(),
            "--motion-blur",
            on(self.motion_blur),
            "--depth-of-field",
            on(self.depth_of_field),
            "--despeckle",
            bit(self.despeckle),
            "--perf-overlay",
            bit(self.perf_overlay),
        ]);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Job {
    Play,
    Shaders,
    Pipelines,
    Blends,
}

#[derive(Default)]
struct Session {
    busy: bool,
    close: Option<ChildStdin>,
}

#[derive(Clone)]
struct Mac {
    root: PathBuf,
    profile: PathBuf,
    reference: Option<String>,
    input_script: Option<PathBuf>,
    session: Arc<Mutex<Session>>,
}

impl Mac {
    fn command(&self, action: &str) -> Command {
        let mut cmd = Command::new("/bin/bash");
        cmd.current_dir(&self.root)
            .arg(self.root.join("start-macos.sh"))
            .arg(action)
            .env("PUFFIN_HOME", self.profile.parent().unwrap())
            .env_remove("PUFFIN_LAUNCHER_STDIN")
            .stdin(Stdio::null());
        cmd
    }

    fn launch(&self, job: Job, prefs: &Preferences) -> Result<Command> {
        let mut cmd = self.command(match job {
            Job::Play => "play",
            Job::Shaders => "prepare",
            Job::Pipelines | Job::Blends => "prepare-pipelines",
        });
        prefs.apply(&mut cmd)?;
        if job == Job::Play {
            cmd.env("PUFFIN_LAUNCHER_STDIN", "1").stdin(Stdio::piped());
            if let Some(name) = &self.reference {
                cmd.arg("--reference-save").arg(name);
                if let Some(path) = &self.input_script {
                    cmd.arg("--input-script").arg(path);
                }
            }
        } else if job == Job::Blends {
            cmd.arg("--dual-source");
        }
        Ok(cmd)
    }

    fn config_path(&self) -> PathBuf {
        self.profile.join("launcher.json")
    }

    fn load(&self) -> Result<Preferences> {
        let text = settings::read_optional(&self.config_path())?;
        if text.is_empty() {
            return Ok(Preferences::default());
        }
        let prefs: Preferences = serde_json::from_str(&text)?;
        prefs.validate()?;
        Ok(prefs)
    }

    fn save(&self, prefs: &Preferences) -> Result<()> {
        prefs.validate()?;
        // A reference session must not overwrite the normal launcher profile.
        if self.reference.is_none() {
            ensure_profile(&self.profile)?;
            settings::atomic_write(&self.config_path(), &serde_json::to_vec_pretty(prefs)?)?;
        }
        Ok(())
    }
}

fn sysctl(key: &str) -> Option<String> {
    let out = Command::new("/usr/sbin/sysctl")
        .args(["-n", key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8(out.stdout).ok()?.trim().to_owned())
}

#[tauri::command]
fn mac_bootstrap(state: State<'_, Mac>) -> serde_json::Value {
    let (prefs, warning) = match state.load() {
        Ok(prefs) => (prefs, None),
        Err(e) => (
            Preferences::default(),
            Some(format!(
                "Could not load launcher settings. Defaults are shown. {e:#}"
            )),
        ),
    };
    serde_json::json!({
        "prefs": prefs, "defaults": Preferences::default(), "sizes": sizes(), "warning":warning,
        "reference":state.reference.is_some(), "chip":sysctl("machdep.cpu.brand_string"),
        "memory":sysctl("hw.memsize").and_then(|v| v.parse::<u64>().ok()).map(|v| v >> 30),
        "version":env!("CARGO_PKG_VERSION"), "busy":state.session.lock().unwrap().busy,
    })
}

fn failure(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.lines()
        .rev()
        .find(|s| s.starts_with("Puffin:"))
        .or_else(|| text.lines().rev().find(|l| !l.is_empty()))
        .unwrap_or("The Mac runner could not complete this operation. Check the local logs.")
        .chars()
        .take(512)
        .collect()
}

#[tauri::command]
async fn mac_check(state: State<'_, Mac>, game_dir: Option<PathBuf>) -> Reply<serde_json::Value> {
    let mac = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        reply((|| {
            check_game(game_dir.as_deref())?;
            let mut cmd = mac.command("launcher-info");
            if let Some(path) = game_dir {
                cmd.arg(path);
            }
            let output = cmd.output().context("Checking the Mac runtime")?;
            ensure!(output.status.success(), "{}", failure(&output.stderr));
            Ok(serde_json::from_slice(&output.stdout)?)
        })())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn mac_save(state: State<'_, Mac>, prefs: Preferences) -> Reply<()> {
    reply(state.save(&prefs))
}

#[tauri::command]
fn mac_logs(state: State<'_, Mac>) -> Reply<()> {
    reply((|| {
        let logs = state.profile.join("logs");
        fs::create_dir_all(&logs)?;
        ensure!(
            Command::new("/usr/bin/open").arg(logs).status()?.success(),
            "Could not open the logs folder."
        );
        Ok(())
    })())
}

#[tauri::command]
fn mac_close_game(state: State<'_, Mac>) -> Reply<()> {
    let mut session = state.session.lock().unwrap();
    let pipe = session
        .close
        .as_mut()
        .ok_or("Close the game from its own window.")?;
    pipe.write_all(b"close\n").map_err(|e| e.to_string())
}

fn progress(line: &str) -> Option<&str> {
    if line.starts_with("Private test log:") {
        return Some("playing");
    }
    if line == "CLOSE_FAILED" {
        return Some("close-failed");
    }
    let fraction = line.strip_prefix("PROGRESS ")?;
    let (n, total) = fraction.split_once('/')?;
    let total = total.parse::<u64>().ok()?;
    (total > 0 && n.parse::<u64>().ok()? <= total).then_some(fraction)
}

// Return end-of-session warnings in the command reply so they cannot race
// the last progress event or the launcher's subsequent readiness check.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunReport {
    upscale_failed: bool,
    generation_failed: bool,
}

impl RunReport {
    fn observe(&mut self, line: &str) {
        match line {
            "METALFX_UPSCALE_FAILED" => self.upscale_failed = true,
            "METALFX_FG_FAILED" => self.generation_failed = true,
            _ => {}
        }
    }
}

fn execute(mac: &Mac, app: &AppHandle, job: Job, prefs: &Preferences) -> Result<RunReport> {
    let mut child = mac
        .launch(job, prefs)?
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Starting the Mac runner")?;
    mac.session.lock().unwrap().close = child.stdin.take();
    // Drain both streams. Game output stays in its existing private log.
    // Only progress, feature status and the runner's final error reach the webview.
    let stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut tail = std::collections::VecDeque::new();
        for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
            if tail.len() == 12 {
                tail.pop_front();
            }
            tail.push_back(line);
        }
        tail.make_contiguous().join(&b'\n')
    });
    let mut report = RunReport::default();
    for line in BufReader::new(child.stdout.take().unwrap())
        .split(b'\n')
        .map_while(Result::ok)
    {
        let line = String::from_utf8_lossy(&line);
        report.observe(line.trim());
        if let Some(update) = progress(line.trim()) {
            let _ = app.emit("mac-progress", update);
        }
    }
    let status = child.wait()?;
    let errors = reader.join().unwrap_or_default();
    ensure!(status.success(), "{}", failure(&errors));
    Ok(report)
}

#[tauri::command]
async fn mac_run(
    app: AppHandle,
    state: State<'_, Mac>,
    job: Job,
    prefs: Preferences,
) -> Reply<RunReport> {
    let mac = state.inner().clone();
    {
        let mut session = mac.session.lock().unwrap();
        if session.busy {
            return Err("Puffin is already busy.".into());
        }
        session.busy = true;
    }
    let result =
        async_runtime::spawn_blocking(move || reply(execute(&mac, &app, job, &prefs))).await;
    *state.session.lock().unwrap() = Session::default();
    result.map_err(|e| e.to_string())?
}

fn source_root() -> Result<PathBuf> {
    // Support moving the checkout together with target/macos/Puffin.app.
    // Never search a game directory or the caller's working directory for scripts.
    let exe = env::current_exe()?;
    let bundle = Path::new("target/macos/Puffin.app/Contents/MacOS/larp-launcher");
    let root = if exe.ends_with(bundle) {
        exe.ancestors()
            .nth(bundle.components().count())
            .unwrap()
            .to_owned()
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()?
    };
    ensure!(
        root.join(".larp-root").is_file() && root.join("start-macos.sh").is_file(),
        "Keep Puffin.app inside the checkout's target/macos folder."
    );
    Ok(root)
}

pub(super) fn configure(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder
        .setup(|app| {
            let root = source_root()?;
            let home = env::var_os("PUFFIN_HOME").map(PathBuf::from).unwrap_or(
                app.path()
                    .home_dir()?
                    .join("Library/Application Support/Puffin-Mac"),
            );
            let profile = home.join("local");
            ensure_profile(&profile)?;
            let mut args = env::args().skip(1);
            let reference = if args.any(|a| a == "--reference-save") {
                Some(
                    args.next()
                        .filter(|s| !s.is_empty())
                        .context("Missing reference save name.")?,
                )
            } else {
                None
            };
            let input_script = if reference.is_some() && args.any(|a| a == "--input-script") {
                let path = PathBuf::from(args.next().context("Missing input script path.")?);
                if !path.is_file() {
                    return Err("Expected an input script file.".into());
                }
                Some(path.canonicalize()?)
            } else {
                None
            };
            app.manage(Mac {
                root,
                profile,
                reference,
                input_script,
                session: Arc::default(),
            });
            tauri::WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?.build()?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.state::<Mac>().session.lock().unwrap().busy {
                    api.prevent_close();
                    let _ = window.emit("mac-busy", ());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            mac_bootstrap,
            mac_check,
            mac_save,
            mac_run,
            mac_close_game,
            mac_logs
        ])
}

fn ensure_profile(profile: &Path) -> Result<()> {
    // The launcher can save preferences before the first runner check completes.
    // Resolve existing parent links even when a new profile has no files yet.
    ensure!(
        profile.is_absolute()
            && !profile
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        "Use an absolute PUFFIN_HOME outside the source checkout."
    );
    let parent = profile
        .ancestors()
        .find(|p| p.exists())
        .context("Missing profile parent.")?;
    let resolved = parent.canonicalize()?;
    ensure!(
        !resolved.ancestors().any(|d| d.join(".larp-root").exists()),
        "Keep the launcher profile outside the source checkout."
    );
    ensure!(
        !resolved.ancestors().any(|d| d.join("game_scarlett_master.exe").is_file()),
        "Keep the launcher profile outside the game directory."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(temp: &Path) -> Mac {
        Mac {
            root: temp.join("My Puffin checkout"),
            profile: temp.join("local"),
            reference: None,
            input_script: None,
            session: Arc::default(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn preferences_cannot_be_redirected_into_a_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("checkout");
        fs::create_dir(&root).unwrap();
        fs::write(root.join(".larp-root"), "").unwrap();
        let profile = tmp.path().join("local");
        ensure_profile(&profile).unwrap();
        std::os::unix::fs::symlink(&root, &profile).unwrap();
        assert!(ensure_profile(&profile).is_err());
        assert!(ensure_profile(&profile.join("missing/local")).is_err());
    }

    #[test]
    fn profile_cannot_redirect_preferences_into_a_game_after_startup() {
        let temp = tempfile::tempdir().unwrap();
        let mac = fixture(temp.path());
        let game = temp.path().join("game");
        fs::create_dir(&game).unwrap();
        fs::write(game.join("game_scarlett_master.exe"), "").unwrap();
        ensure_profile(&mac.profile).unwrap();
        std::os::unix::fs::symlink(&game, &mac.profile).unwrap();
        assert!(mac.save(&Preferences::default()).is_err());
        assert!(!game.join("launcher.json").exists());
    }

    #[test]
    fn graphics_choices_reject_unsupported_combinations() {
        let mut p = Preferences::default();
        p.validate().unwrap();
        for resolution in sizes() {
            p.resolution = resolution;
            p.scaling_mode = "1/1".into();
            assert_eq!(p.validate().is_ok(), p.resolution == DEFAULT_SIZE);
            p.scaling_mode = "2/3".into();
            p.validate().unwrap();
        }
        for bad in [
            r#"{"displayMode":"fullscreen"}"#,
            r#"{"resolution":"1920x1200","scalingMode":"2/3"}"#,
            r#"{"textureDetail":3}"#,
            r#"{"frameRate":0}"#,
            r#"{"gameDir":"--reference-save"}"#,
            r#"{"scalingMode":"fsr"}"#,
            r#"{"resolution":"1920x1080","scalingMode":"2/3","upscaler":"fsr"}"#,
            r#"{"upscaler":"metalfx"}"#,
            r#"{"metalMode":5}"#,
            r#"{"frameGeneration":"2x","metalMode":4}"#,
            r#"{"frameGeneration":true}"#,
        ] {
            assert!(!serde_json::from_str::<Preferences>(bad).is_ok_and(|p| p.validate().is_ok()));
        }
    }

    #[test]
    fn older_settings_keep_builtin_scaling_and_generation_off() {
        let prefs: Preferences = serde_json::from_str(
            r#"{"resolution":"1920x1080","scalingMode":"2/3","frameRate":40}"#,
        )
        .unwrap();
        prefs.validate().unwrap();
        assert_eq!(prefs.upscaler, "game");
        assert_eq!(prefs.frame_generation, "off");
        assert_eq!(prefs.metal_mode, 3);
        assert_eq!(prefs.frame_rate, 40);
    }

    #[test]
    fn metalfx_at_720p_and_1080p_requires_metal_4_only_for_generation() {
        let mut p = Preferences {
            upscaler: "metalfx".into(),
            scaling_mode: "2/3".into(),
            ..Preferences::default()
        };
        for resolution in sizes() {
            p.resolution = resolution;
            for mode in [3, 4] {
                p.metal_mode = mode;
                for generation in ["off", "2x", "3x"] {
                    p.frame_generation = generation.into();
                    let expected = matches!(p.resolution.as_str(), "1280x720" | "1920x1080")
                        && (generation == "off" || (generation == "2x" && mode == 4));
                    assert_eq!(p.validate().is_ok(), expected, "{p:?}");
                }
            }
        }
    }

    #[test]
    fn launcher_settings_round_trip_without_editing_saves() {
        let tmp = tempfile::tempdir().unwrap();
        let mut mac = fixture(tmp.path());
        assert_eq!(mac.load().unwrap(), Preferences::default());
        let mut prefs = Preferences {
            game_dir: Some(tmp.path().join("Game Folder")),
            perf_overlay: true,
            resolution: "1920x1080".into(),
            upscaler: "metalfx".into(),
            scaling_mode: "2/3".into(),
            frame_generation: "2x".into(),
            metal_mode: 4,
            ..Preferences::default()
        };
        mac.save(&prefs).unwrap();
        assert_eq!(mac.load().unwrap(), prefs);
        mac.reference = Some("snapshot".into());
        prefs.frame_rate = 60;
        mac.save(&prefs).unwrap();
        assert_eq!(mac.load().unwrap().frame_rate, 30);
        mac.reference = None;
        prefs.frame_rate = 0;
        assert!(mac.save(&prefs).is_err());
        assert_eq!(mac.load().unwrap().frame_rate, 30);
        assert!(!mac.profile.join("data").exists());
        fs::write(mac.config_path(), "torn").unwrap();
        assert!(mac.load().is_err());
    }

    #[test]
    fn only_reference_play_can_drive_from_a_script() {
        let tmp = tempfile::tempdir().unwrap();
        let mut mac = fixture(tmp.path());
        let script = tmp.path().join("input script.txt");
        mac.input_script = Some(script.clone());
        let args = |m: &Mac, job| {
            m.launch(job, &Preferences::default())
                .unwrap()
                .get_args()
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        };
        assert!(!args(&mac, Job::Play).contains(&script));
        mac.reference = Some("fixed".into());
        assert!(
            args(&mac, Job::Play).ends_with(&[PathBuf::from("--input-script"), script.clone()])
        );
        assert!(!args(&mac, Job::Pipelines).contains(&script));
    }

    #[test]
    fn runner_receives_individual_arguments_and_only_play_uses_save() {
        let tmp = tempfile::tempdir().unwrap();
        let mut mac = fixture(tmp.path());
        mac.reference = Some("snapshot".into());
        let game = tmp.path().join("A game & more");
        let prefs = Preferences {
            game_dir: Some(game.clone()),
            resolution: "1920x1080".into(),
            display_mode: "borderless".into(),
            scaling_mode: "2/3".into(),
            upscaler: "metalfx".into(),
            frame_generation: "2x".into(),
            metal_mode: 4,
            frame_rate: 40,
            texture_detail: 1,
            motion_blur: true,
            depth_of_field: true,
            despeckle: false,
            perf_overlay: true,
        };
        for (job, action) in [
            (Job::Play, "play"),
            (Job::Shaders, "prepare"),
            (Job::Pipelines, "prepare-pipelines"),
            (Job::Blends, "prepare-pipelines"),
        ] {
            let cmd = mac.launch(job, &prefs).unwrap();
            let env = cmd.get_envs().collect::<std::collections::BTreeMap<_, _>>();
            assert_eq!(
                env[std::ffi::OsStr::new("PUFFIN_HOME")],
                Some(tmp.path().as_os_str())
            );
            assert_eq!(
                env[std::ffi::OsStr::new("PUFFIN_LAUNCHER_STDIN")],
                (job == Job::Play).then_some(std::ffi::OsStr::new("1"))
            );
            let args = cmd
                .get_args()
                .map(|s| s.to_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(Path::new(args[0]), mac.root.join("start-macos.sh"));
            assert_eq!(args[1], action);
            assert_eq!(Path::new(args[2]), game);
            assert_eq!(
                &args[3..27],
                [
                    "--resolution",
                    "1920x1080",
                    "--scaling-mode",
                    "2/3",
                    "--upscaler",
                    "metalfx",
                    "--frame-generation",
                    "2x",
                    "--metal-mode",
                    "4",
                    "--display-mode",
                    "borderless",
                    "--frame-rate",
                    "40",
                    "--texture-detail",
                    "1",
                    "--motion-blur",
                    "on",
                    "--depth-of-field",
                    "on",
                    "--despeckle",
                    "0",
                    "--perf-overlay",
                    "1"
                ]
            );
            assert_eq!(
                args.ends_with(&["--reference-save", "snapshot"]),
                job == Job::Play
            );
            assert_eq!(args.contains(&"--dual-source"), job == Job::Blends);
        }
    }

    #[test]
    fn reports_aggregate_progress_and_runner_errors() {
        assert_eq!(
            progress("Private test log: local/file.log"),
            Some("playing")
        );
        assert_eq!(progress("PROGRESS 1/10"), Some("1/10"));
        assert_eq!(progress("CLOSE_FAILED"), Some("close-failed"));
        for msg in ["PROGRESS 1/0", "PROGRESS 4/3", "PROGRESS name", "random"] {
            assert_eq!(progress(msg), None);
        }
        assert_eq!(
            failure(b"info\nPuffin: missing files\nSee local log"),
            "Puffin: missing files"
        );
    }

    #[test]
    fn feature_warnings_require_exact_runner_markers() {
        let mut report = RunReport::default();
        report.observe("log containing METALFX_UPSCALE_FAILED");
        report.observe("METALFX_FG_FAILED: other text");
        assert!(!report.generation_failed && !report.upscale_failed);
        report.observe("METALFX_FG_FAILED");
        assert!(report.generation_failed && !report.upscale_failed);
        report.observe("METALFX_UPSCALE_FAILED");
        report.observe("METALFX_FG_FAILED");
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            serde_json::json!({"generationFailed":true,"upscaleFailed":true})
        );
    }
}
