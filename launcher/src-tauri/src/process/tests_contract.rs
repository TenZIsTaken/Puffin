use super::*;
use crate::tests_contract::isolated;
use serde_json::{json, to_value};
use std::collections::BTreeMap;

fn fixture(root: &Path) -> Config {
    let game = root.join("game $ 雪");
    fs::create_dir_all(&game).unwrap();
    fs::create_dir_all(root.join("shader-replace")).unwrap();
    fs::write(game.join(GAME_EXE), "").unwrap();
    fs::write(root.join("puffin.exe"), "").unwrap();
    Config {
        paths: config::Paths {
            larp_exe: root.join("puffin.exe"),
            game_dir: game,
            cache_dir: root.join("warm cache"),
            data_dir: root.join("profile"),
            ..Default::default()
        },
        ..Default::default()
    }
}

// Expand only the expected paths. Keep the actual argv and env byte-for-byte,
// including Windows separators, spaces and the spelling of the supplied root.
fn expand(root: &Path, value: &str) -> String {
    match value.strip_prefix("@/") {
        Some(path) => root
            .join(path.replace('/', std::path::MAIN_SEPARATOR_STR))
            .into_os_string()
            .into_string()
            .unwrap(),
        None => value.to_owned(),
    }
}

type Env = BTreeMap<&'static str, &'static str>;

fn basic() -> Env {
    Env::from([
        ("LARP_LOG", "info"),
        ("NO_COLOR", "1"),
        ("LARP_CACHE_DIR", "@/warm cache"),
        ("LARP_DATA_DIR", "@/profile"),
        ("LARP_GAME_DIR", "@/game $ 雪"),
        ("LARP_SHADER_REPLACE", "@/shader-replace"),
    ])
}

fn shared() -> Env {
    let mut env = basic();
    env.extend([
        ("LARP_DLSS_PATH", "@/dlss"),
        ("LARP_FSR_PATH", "@/fsr"),
        ("LARP_RT", "hardware"),
        ("LARP_ULTRAWIDE", "0"),
        ("LARP_XESS_PATH", "@/xess"),
    ]);
    env
}

fn play() -> Env {
    let mut env = shared();
    env.extend([
        ("LARP_DS_TRIGGER_STRENGTH", "strong"),
        ("LARP_LAZY_PIPELINES", "0"),
        ("LARP_MNK_BINDINGS", "@/game $ 雪/bindings.ini"),
        ("LARP_OVERLAY_THEME", "cobalt"),
        ("LARP_PERF_OVERLAY", "0"),
        ("LARP_SUBRENDER_WORKERS", "8"),
    ]);
    env
}

fn assert_command(child: &Command, root: &Path, args: &[&str], env: Env) {
    assert_eq!(child.get_program(), root.join("puffin.exe").as_os_str());
    assert_eq!(child.get_current_dir(), Some(root));
    assert_eq!(
        child
            .get_args()
            .map(|v| v.to_str().unwrap())
            .collect::<Vec<_>>(),
        args.iter().map(|s| expand(root, s)).collect::<Vec<_>>()
    );
    let actual: BTreeMap<_, _> = child
        .get_envs()
        .filter_map(|(key, value)| {
            Some((key.to_str().unwrap(), value?.to_str().unwrap().to_owned()))
        })
        .collect();
    let expected = env
        .into_iter()
        .map(|(key, value)| (key, expand(root, value)))
        .collect();
    assert_eq!(actual, expected, "{args:?}");
}

fn action(config: &Config, root: &Path, kind: Kind, translate: bool) -> Command {
    config.validate().unwrap();
    let mut child = prepare_command_for_adapter(config, root, kind, None).unwrap();
    append_action_args(&mut child, config, kind, translate);
    child
}

#[test]
fn default_play_command() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = fixture(root);
    assert_eq!(runtime_dir(&config.paths.larp_exe).unwrap(), root);
    let child = action(&config, root, Kind::Play, false);
    assert_command(
        &child,
        root,
        &[
            "run",
            "@/game $ 雪/game_scarlett_master.exe",
            "--execute",
            "--console",
            "series-s",
            "--",
            "-skipToIIS",
        ],
        play(),
    );
    assert!(config.paths.game_dir.join("bindings.ini").is_file());
    assert!(config.paths.cache_dir.join("shaders").is_dir());
}

#[test]
fn configured_play_and_balanced_have_distinct_environment_contracts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    config.launch = config::LaunchOptions {
        console: "series-x".into(),
        resolution: "2560x1440".into(),
        skip_intro: false,
        stream_budget: Some(3072),
        card_budget: Some(6144),
        kept_mips_mb: Some(512),
        ultimate_edition: true,
        vice_city_pack: true,
        dlss_preset: "K".into(),
        dlss_int8: "m-int8".into(),
        mip_bias: Some(-0.5),
        subrender_workers: 5,
        lazy_pipelines: true,
        prepare_mode: "balanced".into(),
        perf_overlay: true,
        hide_pipeline_banner: true,
        game_language: "pt-BR".into(),
        ultrawide: true,
        disable_native_mods: true,
        allow_tearing: false,
        vsync: true,
        async_compute: false,
        weather_fix: true,
        gpu_crash_diagnostics: true,
        ds_input: PlayStationInput::Sdl,
        ds_triggers: false,
        ds_trigger_strength: "weak".into(),
        ds_lightbar: "amber".into(),
        ds_haptics: false,
        dstorage_cache_gb: Some(0),
        ..Default::default()
    };
    config
        .theme
        .colors
        .insert("accent".into(), "#abcdef".into());
    config.paths.bindings = root.join("custom.ini");
    fs::write(&config.paths.bindings, "").unwrap();
    for (dir, marker) in [
        ("dlss", "nvngx_dlss.dll"),
        ("fsr", "amd_fidelityfx_loader_dx12.dll"),
        ("xess", "libxess_fg.dll"),
        ("dlss-int8", "dlssg_sm86.dll"),
        ("streamline", "sl.interposer.dll"),
        ("mfg", "MFGUnlocker.dll"),
    ] {
        let folder = config.paths.game_dir.join("bin").join(dir);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(marker), "").unwrap();
    }
    // Beside the runner wins over the same marker under game/bin.
    fs::create_dir(root.join("dlss")).unwrap();
    fs::write(root.join("dlss/nvngx_dlss.dll"), "").unwrap();

    let mut expected = shared();
    expected.extend([
        ("LARP_D3D12_DRED", "1"),
        ("LARP_DLSS_INT8", "m-int8"),
        ("LARP_DLSS_INT8_DIR", "@/game $ 雪/bin/dlss-int8"),
        ("LARP_DS_SDL", "1"),
        ("LARP_DUALSENSE", "auto"),
        ("LARP_FSR_PATH", "@/game $ 雪/bin/fsr"),
        ("LARP_MFG_UNLOCKER", "@/game $ 雪/bin/mfg/MFGUnlocker.dll"),
        ("LARP_MIP_BIAS", "-0.5"),
        ("LARP_NO_MODS", "1"),
        ("LARP_RESOLUTION", "2560x1440"),
        ("LARP_STREAMLINE_DIR", "@/game $ 雪/bin/streamline"),
        ("LARP_ULTRAWIDE", "1"),
        ("LARP_XESS_PATH", "@/game $ 雪/bin/xess"),
    ]);
    assert_command(
        &action(&config, root, Kind::Shaders, false),
        root,
        &[
            "prepare-shaders",
            "@/game $ 雪",
            "--prepare-mode",
            "balanced",
        ],
        expected.clone(),
    );
    assert!(!root.join(MFG_UI_INI).exists());

    expected.extend([
        ("LARP_ASYNC_COMPUTE", "0"),
        ("LARP_DLSS_PRESET", "K"),
        ("LARP_DSTORAGE_CACHE_GB", "0"),
        ("LARP_DS_HAPTICS", "0"),
        ("LARP_DS_LIGHTBAR", "amber"),
        ("LARP_DS_TRIGGERS", "0"),
        ("LARP_DS_TRIGGER_STRENGTH", "weak"),
        ("LARP_GAME_LANGUAGE", "pt-BR"),
        ("LARP_HIDE_PIPELINE_BANNER", "1"),
        ("LARP_KEPT_MIPS_MB", "512"),
        ("LARP_LAZY_PIPELINES", "1"),
        ("LARP_MNK_BINDINGS", "@/custom.ini"),
        ("LARP_NO_TEARING", "1"),
        ("LARP_OVERLAY_THEME", "cobalt;accent=#abcdef"),
        ("LARP_OWNED", "9PN4LLBR8RCH,9PLVSSH8849X"),
        ("LARP_PERF_OVERLAY", "1"),
        ("LARP_SUBRENDER_WORKERS", "5"),
        ("LARP_VSYNC", "1"),
        ("LARP_WEATHER_FIX", "1"),
    ]);
    assert_command(
        &action(&config, root, Kind::Play, false),
        root,
        &[
            "run",
            "@/game $ 雪/game_scarlett_master.exe",
            "--execute",
            "--console",
            "series-x",
            "--stream-budget",
            "3072",
            "--card-budget",
            "6144",
            "--",
        ],
        expected,
    );
    assert!(root.join(MFG_UI_INI).is_file());
}

#[test]
fn prepare_and_legacy_translate_argv_and_environment() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    for (mode, translate, args, env) in [
        (
            "full",
            false,
            &["prepare-shaders", "@/game $ 雪", "--pipelines"][..],
            basic(),
        ),
        ("fast", false, &["prepare-shaders", "@/game $ 雪"], basic()),
        (
            "balanced",
            false,
            &[
                "prepare-shaders",
                "@/game $ 雪",
                "--prepare-mode",
                "balanced",
            ],
            shared(),
        ),
        (
            "full",
            true,
            &["translate", "@/game $ 雪", "--pipelines"],
            basic(),
        ),
        ("fast", true, &["translate", "@/game $ 雪"], basic()),
    ] {
        config.launch.prepare_mode = mode.into();
        assert_command(
            &action(&config, root, Kind::Shaders, translate),
            root,
            args,
            env,
        );
    }
    config.launch.prepare_mode = "balanced".into();
    let mut warp =
        prepare_command_for_adapter(&config, root, Kind::Shaders, Some("1".as_ref())).unwrap();
    append_action_args(&mut warp, &config, Kind::Shaders, false);
    assert_command(
        &warp,
        root,
        &[
            "prepare-shaders",
            "@/game $ 雪",
            "--prepare-mode",
            "balanced",
        ],
        basic(),
    );
    assert!(!config.paths.data_dir.exists());
    assert!(!config.paths.game_dir.join("bindings.ini").exists());
    assert!(config.paths.cache_dir.join("shaders").is_dir());
}

#[test]
fn preparation_can_omit_a_relative_profile_but_play_requires_absolute_data() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    config.paths.data_dir = "relative".into();
    assert!(prepare_command(&config, root, Kind::Play).is_err());
    for mode in ["fast", "full", "balanced"] {
        config.launch.prepare_mode = mode.into();
        let child = action(&config, root, Kind::Shaders, false);
        assert!(
            !child
                .get_envs()
                .any(|(key, value)| key == "LARP_DATA_DIR" && value.is_some())
        );
    }
    config.paths.data_dir = root.join("profile");
    config.paths.cache_dir = "relative".into();
    for kind in [Kind::Play, Kind::Shaders] {
        assert!(prepare_command(&config, root, kind).is_err());
    }
}

#[test]
#[cfg(windows)]
fn only_an_unsupported_failed_preparation_can_fall_back_and_never_balanced() {
    use std::os::windows::process::ExitStatusExt;

    let runner = Runner::default();
    let decide = |kind, mode, code, line| {
        let report = RunReport {
            exit: ExitStatus::from_raw(code),
            pid: 0,
            started: 0,
            unknown_prepare: unsupported_preparation(line),
            compatibility_mode: false,
            diagnostics: Diagnostics::default(),
        };
        runner.should_translate(kind, &report, mode)
    };
    let unknown = "error: unrecognized subcommand 'prepare-shaders'";
    for mode in ["fast", "full"] {
        assert!(decide(Kind::Shaders, mode, 1, unknown).unwrap());
    }
    for kind in [Kind::Play, Kind::Profile] {
        assert!(!decide(kind, "full", 1, unknown).unwrap());
    }
    assert!(!decide(Kind::Shaders, "full", 0, unknown).unwrap());
    assert!(!decide(Kind::Shaders, "full", 1, "cannot open cache").unwrap());
    let unsupported = "error: unexpected argument '--prepare-mode'";
    assert_eq!(
        decide(Kind::Shaders, "balanced", 1, unsupported)
            .unwrap_err()
            .to_string(),
        "Balanced requires a newer Puffin core. Update or choose Fast or Full."
    );
    runner.active.lock().unwrap().cancelled = true;
    for mode in ["fast", "full", "balanced"] {
        assert!(!decide(Kind::Shaders, mode, 1, unknown).unwrap());
    }
}

#[test]
fn launch_and_setup_resolve_the_same_shader_pack() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    let check = |cfg: &Config, expected: &Path| {
        assert_eq!(
            crate::pcsetup::resolve_shader_replace_dir(cfg, root).as_deref(),
            Some(expected)
        );
        for kind in [Kind::Play, Kind::Shaders] {
            let cmd = action(cfg, root, kind, false);
            let pack = cmd
                .get_envs()
                .find(|(key, _)| *key == "LARP_SHADER_REPLACE")
                .unwrap()
                .1;
            assert_eq!(pack, Some(expected.as_os_str()));
        }
    };
    let bundled = root.join("shader-replace");
    check(&config, &bundled);
    config.paths.shader_replace = root.join("custom");
    assert!(crate::pcsetup::resolve_shader_replace_dir(&config, root).is_none());
    for kind in [Kind::Play, Kind::Shaders] {
        assert!(prepare_command(&config, root, kind).is_err());
    }
    fs::create_dir(&config.paths.shader_replace).unwrap();
    check(&config, &config.paths.shader_replace);
    config.paths.shader_replace.clear();
    fs::remove_dir(bundled).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    check(&config, &source);
}

#[test]
fn explicit_profile_and_play_probe_have_different_guards_and_environments() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut config = fixture(root);
    config.launch.dlss_preset = "K".into();
    config.launch.dlss_int8 = "m-int8".into();
    for vendor in [None, Some(0x1002), Some(0x8086)] {
        assert!(configure_for_vendor(&mut config.clone(), Kind::Profile, vendor).is_err());
        for kind in [Kind::Play, Kind::Shaders] {
            let mut effective = config.clone();
            assert!(!configure_for_vendor(&mut effective, kind, vendor).unwrap());
            assert!(!effective.launch.use_mfg_unlocker);
            assert_eq!(effective.launch.dlss_preset, "default");
            assert_eq!(effective.launch.dlss_int8, "off");
        }
    }
    for kind in [Kind::Play, Kind::Shaders, Kind::Profile] {
        let mut effective = config.clone();
        assert!(configure_for_vendor(&mut effective, kind, Some(0x10de)).unwrap());
        assert_eq!(effective, config);
    }
    config.paths.game_dir.clear();
    assert_command(
        &action(&config, root, Kind::Profile, false),
        root,
        &["nvprofile"],
        Env::from([("LARP_LOG", "info"), ("NO_COLOR", "1")]),
    );
    assert!(!config.paths.cache_dir.exists());
    let exe = &config.paths.larp_exe;
    for name in [None, Some("GeForce RTX"), Some("AMD Radeon")] {
        assert!(nvprofile_probe(name, exe, root).is_none());
    }
    let probe = nvprofile_probe(Some("nViDiA GeForce"), exe, root).unwrap();
    assert_command(&probe, root, &["nvprofile"], Env::new());
    assert_eq!(probe.get_envs().count(), 0);
    assert!(nvprofile_probe(Some("NVIDIA"), &root.join("missing.exe"), root).is_none());
}

// Independent snapshot, including launch settings supplied by the shared title schema.
const MANAGED: &str = "
    LOG GAME_DIR CACHE_DIR SHADER_REPLACE DATA_DIR DLSS_PATH FSR_PATH XESS_PATH
    STREAMLINE_DIR MNK_BINDINGS OVERLAY_THEME XESS_FG MFG_UNLOCKER DLSS_PRESET
    DLSS_INT8 DLSS_INT8_DIR OWNED RT SUBRENDER_WORKERS THIN_ELASTIC LATE_PIPELINES LAZY_PIPELINES PERF_OVERLAY
    HIDE_PIPELINE_BANNER GAME_LANGUAGE ULTRAWIDE MODS_DIR NO_TEARING VSYNC ASYNC_COMPUTE
    WEATHER_FIX RAIN_FIX DS_TRIGGERS DS_HAPTICS DS_TRIGGER_STRENGTH DS_LIGHTBAR MIP_BIAS
    KEPT_MIPS_MB DSTORAGE_CACHE_GB RESOLUTION DISPLAY_MODE HDR FRAME_RATE UPSCALER
    UPSCALER_SCALE SHARPENING SHARPENER RR FRAME_GENERATION FRAME_GENERATOR REFLEX
    TEXTURE_DETAIL SCALING_MODE MOTION_BLUR DEPTH_OF_FIELD FIRST_PERSON VIGNETTE AIM_VIGNETTE DARK_EDGES
    HEAT_HAZE DRAW_SCALE CROWD_DENSITY TRAFFIC_DENSITY PANEL_SCALE
    STAGING_COPY_FENCE
    MESH_FINAL_INDICES MESH_SCHEDULE MESH_EARLY_COUNTS DENSE_USER_DATA
    BOUNDED_STRIDE_LOADS PACKED_RECORDS TABLE_FORWARD WAVE_SELECTOR RECORD_ADDRESS
    MESH_PREDICATE CUBE_DIRECTION INDEXED_SRVS SCALAR_SELECTOR
    UPLOAD_RESERVE_PACK TEXTURE_READS IDLE_READ_TRIM FRAME_PROGRAM HEAP_PACKED
    STAGING_REGIONS STREAM_CLOSE PROMOTED_PROGRAM STREAM_UNIFIED
    HEAP_SCATTER PRESENT_SOURCES WAIT_PIPELINES QUAD_VARIANT_WAIT
    DEFER_LISTS THIN_LARGEST_FIRST THIN_WORK THIN_DIRECT";

#[test]
fn every_action_removes_stale_managed_values_and_inherits_user_overrides() {
    isolated(
        |child, _| {
            // Seed the actual declarations so additions also differ from the golden map.
            for key in MANAGED_LARP_ENV_KEYS
                .iter()
                .copied()
                .chain(OPTIMIZED_ENV.iter().map(|(key, _)| *key))
                .chain(["LARP_STAGING_COPY_FENCE"])
                .chain(SETTINGS.iter().filter_map(|def| def.env))
            {
                child.env(key, "stale");
            }
            child.env("larp_hdr", "mixed case");
            for key in [
                "PIPELINE_WORKERS",
                "RT_FAST_TRACE",
                "NO_MODS",
                "WARP",
                "D3D12_DRED",
                "DUALSENSE",
                "DS_SDL",
                "MOUSE_RAW_THREAD",
                "FUTURE_OVERRIDE",
            ] {
                child.env(format!("LARP_{key}"), "override");
            }
        },
        |root| {
            let mut config = fixture(root);
            for (kind, mode, translate, set) in [
                (Kind::Play, "full", false, play()),
                (Kind::Shaders, "full", false, basic()),
                (Kind::Shaders, "fast", false, basic()),
                (Kind::Shaders, "balanced", false, shared()),
                (Kind::Shaders, "full", true, basic()),
                (Kind::Shaders, "fast", true, basic()),
                (
                    Kind::Profile,
                    "full",
                    false,
                    Env::from([("LARP_LOG", "info"), ("NO_COLOR", "1")]),
                ),
            ] {
                config.launch.prepare_mode = mode.into();
                let mut expected: BTreeMap<_, _> = MANAGED
                    .split_whitespace()
                    .map(|key| (format!("LARP_{key}"), None))
                    .collect();
                expected.extend(
                    set.into_iter()
                        .map(|(key, value)| (key.to_owned(), Some(expand(root, value)))),
                );
                let mut child = prepare_command(&config, root, kind).unwrap();
                append_action_args(&mut child, &config, kind, translate);
                // Missing entries inherit, explicit None removes. Comparing both
                // catches accidental clearing of diagnostics even on Profile.
                let actual: BTreeMap<_, _> = child
                    .get_envs()
                    .map(|(key, value)| {
                        (
                            key.to_str().unwrap().to_ascii_uppercase(),
                            value.map(|v| v.to_str().unwrap().to_owned()),
                        )
                    })
                    .collect();
                assert_eq!(actual, expected, "{kind:?} {mode} translate={translate}");
            }
        },
    );
}

#[test]
fn optimized_pipeline_and_command_flags_are_scoped_to_the_selected_engine() {
    use config::EngineBuild::{Optimized, Original};

    const FLAGS: [&str; 15] = [
        "LARP_PSO_LOOKAHEAD",
        "LARP_PSO_BACKGROUND",
        "LARP_PSO_RESIDENCY",
        "LARP_LAZY_DRAWN_REPLAY",
        "LARP_THIN_PACKED",
        "LARP_PSO_EARLY",
        "LARP_PSO_ADAPTIVE",
        "LARP_PSO_LEAD",
        "LARP_PSO_MASK_PRELOAD",
        "LARP_PSO_STREAM_PRIME",
        "LARP_PSO_URGENCY",
        "LARP_SUBMIT_COMPACT",
        "LARP_HEAP_STREAM_WRITE",
        "LARP_STREAM_BORROW",
        "LARP_THIN_BALANCE",
    ];
    isolated(
        |child, _| {
            for key in FLAGS {
                child.env(key.to_ascii_lowercase(), "0");
            }
            child.env("LARP_LAZY_PIPELINES", "stale");
        },
        |root| {
            let config = fixture(root);
            fs::write(root.join("puffin-optimized.exe"), b"optimized").unwrap();
            for choice in [Original, Optimized, Original] {
                for (kind, mode, translate, lazy) in [
                    (Kind::Play, "full", false, false),
                    (Kind::Play, "balanced", false, true),
                    (Kind::Shaders, "full", false, false),
                    (Kind::Shaders, "balanced", false, true),
                    (Kind::Shaders, "fast", false, true),
                    (Kind::Shaders, "full", true, false),
                    (Kind::Shaders, "fast", true, true),
                    (Kind::Profile, "full", false, false),
                ] {
                    let mut run = config.clone();
                    run.launch.engine_build = choice;
                    run.launch.prepare_mode = mode.into();
                    run.launch.lazy_pipelines = lazy;
                    let ctx = LaunchContext::new(&mut run, kind).unwrap();
                    let cmd = planned(&ctx, &run, root, kind, translate).unwrap();
                    // Distinguish inheritance from an explicit env_remove.
                    let change = |key: &str| {
                        cmd.get_envs()
                            .find(|(k, _)| k.eq_ignore_ascii_case(key))
                            .map(|(_, v)| v.map(|value| value.to_str().unwrap()))
                    };
                    let expected = match (choice, kind) {
                        (Original, _) => None,
                        (Optimized, Kind::Profile) => Some(None),
                        (Optimized, _) => Some(Some("1")),
                        (config::EngineBuild::Legacy, _) => unreachable!("Legacy uses its own runtime contract"),
                    };
                    for key in FLAGS {
                        assert_eq!(std::env::var(key).unwrap(), "0");
                        assert_eq!(change(key), expected, "{choice:?} {kind:?} {mode} {key}");
                    }
                    for key in ["LARP_PSO_COMPANIONS", "LARP_PSO_ROUTE_HISTORY", "LARP_THIN_AFFINITY"] {
                        assert_eq!(change(key), None);
                    }
                    let lazy_value = (kind == Kind::Play).then_some(if lazy { "1" } else { "0" });
                    assert_eq!(change("LARP_LAZY_PIPELINES"), Some(lazy_value));
                }
            }
        },
    );
}

#[test]
fn legacy_has_a_separate_play_contract_and_preserves_the_saved_installation() {
    use config::EngineBuild::{Legacy, Optimized, Original};

    isolated(
        |child, _| {
            child.env("larp_leave_out", "drop")
                .env("LARP_ASYNC_MESH", "20")
                .env("LARP_AGILITY", "0")
                .env("LARP_PSO_EARLY", "1")
                .env("LARP_SHADER_REPLACE", "stale")
                .env("LARP_DLSS_PATH", "stale")
                .env("LARP_PIPELINE_CACHE_DIR", "stale");
        },
        |root| {
            let mut cfg = fixture(root);
            fs::write(root.join("puffin-optimized.exe"), "optimized").unwrap();
            let dir = root.join("legacy");
            let exe = dir.join("puffin-legacy.exe");
            for name in [
                "puffin-legacy.exe", "d3d12.dll", "D3D12/D3D12Core.dll",
                "meshemu/tools/dxcompiler.dll", "meshemu/tools/meshemu-conv.exe",
                "fsr/amd_fidelityfx_loader_dx12.dll", "fsr/amd_fidelityfx_upscaler_dx12.dll",
                "ambient.txt", "controls-qwerty.ini", "shader-replace/002e93a6cc2aa355.compute.dxil",
            ] {
                let path = dir.join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, name).unwrap();
            }
            cfg.launch.console = "series-x".into();
            cfg.launch.resolution = "3840x2160".into();
            cfg.launch.dlss_preset = "M".into();
            cfg.launch.perf_overlay = true;
            cfg.paths.shader_replace = root.join("shader-replace");
            cfg.launch.engine_build = Legacy;
            cfg.save(root).unwrap();
            let loaded = Config::load(root).unwrap();
            assert_eq!(loaded, cfg);
            assert_eq!(to_value(crate::platform::capabilities(root, &loaded)).unwrap()["legacyAvailable"], true);
            let controls = loaded.paths.data_dir.join("legacy-controls.ini");
            let cache = loaded.paths.cache_dir.join("legacy");
            let settings = settings::path(&loaded.paths.data_dir);
            settings::atomic_write(&settings, b"[picture]\nupscaler = dlss\n").unwrap();
            for action in [Kind::Shaders, Kind::Profile] {
                assert!(LaunchContext::new(&mut loaded.clone(), action).is_err());
            }
            for (index, engine) in [Legacy, Original, Optimized, Legacy].into_iter().enumerate() {
                let mut run = loaded.clone();
                run.launch.engine_build = engine;
                let ctx = LaunchContext::new(&mut run, Kind::Play).unwrap();
                let cwd = runtime_dir(&run.paths.larp_exe).unwrap();
                let child = planned(&ctx, &run, &cwd, Kind::Play, false).unwrap();
                let env = |key: &str| child.get_envs().find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| v.map(std::path::Path::new));
                if engine != Legacy {
                    assert_eq!(child.get_current_dir(), Some(root));
                    assert_eq!(env("LARP_AMBIENT_LIVE"), None);
                    assert_eq!(env("LARP_RESOLUTION"), Some(Some(Path::new("3840x2160"))));
                    continue;
                }
                assert_eq!(child.get_program(), exe.as_os_str());
                assert_eq!(child.get_current_dir(), Some(dir.as_path()));
                let game = cfg.paths.game_dir.join(GAME_EXE);
                assert_eq!(child.get_args().map(|s| s.to_str().unwrap()).collect::<Vec<_>>(),
                    ["run", game.to_str().unwrap(), "--console", "series-s", "--execute"]);
                for (key, value) in [
                    ("LARP_DATA_DIR", loaded.paths.data_dir.clone()),
                    ("LARP_CACHE_DIR", cache.clone()),
                    ("LARP_PIPELINE_CACHE_DIR", cache.join("pipelines")),
                    ("LARP_SHADER_REPLACE", dir.join("shader-replace")),
                    ("LARP_FSR_PATH", dir.join("fsr")),
                    ("LARP_CONTROLS_INI", controls.clone()),
                    ("LARP_AMBIENT_LIVE", dir.join("ambient.txt")),
                ] {
                    assert_eq!(env(key), Some(Some(value.as_path())), "{key}");
                }
                for (key, value) in [
                    ("LARP_UPSCALER", "fsr"), ("LARP_UPSCALER_SCALE", "performance"),
                    ("LARP_RESOLUTION", "1920x1080"), ("LARP_FRAME_GENERATION", "off"),
                    ("LARP_LAZY_PIPELINES", "1"), ("LARP_NO_MODS", "1"),
                    ("LARP_SUBRENDER_WORKERS", "5"), ("LARP_PERF_OVERLAY", "1"),
                    ("LARP_RT_MISS", "1"), ("LARP_PIPELINE_WAIT_MS", "0"),
                ] {
                    assert_eq!(env(key), Some(Some(Path::new(value))), "{key}");
                }
                for key in ["LARP_LEAVE_OUT", "LARP_ASYNC_MESH", "LARP_AGILITY", "LARP_PSO_EARLY", "LARP_DLSS_PATH"] {
                    assert_eq!(env(key), Some(None), "{key}");
                }
                assert!(cache.join("pipelines").is_dir() && cache.join("shaders").is_dir());
                assert_eq!(fs::read(&settings).unwrap(), b"[picture]\nupscaler = dlss\n");
                if index == 0 {
                    assert_eq!(fs::read(&controls).unwrap(), b"controls-qwerty.ini");
                    fs::write(&controls, b"edited").unwrap();
                } else {
                    assert_eq!(fs::read(&controls).unwrap(), b"edited");
                }
            }
            // Missing assets, aliases and direct selection must never run another engine.
            assert!(crate::platform::check_path("larpExe", &exe).is_err());
            fs::remove_file(dir.join("d3d12.dll")).unwrap();
            assert!(LaunchContext::new(&mut loaded.clone(), Kind::Play).is_err());
            fs::write(dir.join("d3d12.dll"), "proxy").unwrap();
            fs::remove_file(&exe).unwrap();
            assert!(LaunchContext::new(&mut loaded.clone(), Kind::Play).is_err());
            fs::hard_link(&cfg.paths.larp_exe, exe).unwrap();
            assert!(LaunchContext::new(&mut loaded.clone(), Kind::Play).is_err());
        },
    );
}

#[test]
fn both_engines_inherit_user_reach_and_hud_brightness_overrides() {
    use config::EngineBuild::{Optimized, Original};

    isolated(
        |child, _| {
            child.env("larp_frame_warp_max_deg", "2.5");
            child.env("LARP_HDR_PAPER_WHITE", "220");
        },
        |root| {
            let config = fixture(root);
            fs::write(root.join("puffin-optimized.exe"), b"optimized").unwrap();
            settings::atomic_write(
                &settings::path(&config.paths.data_dir),
                b"[picture]\nframe_warp_reach = 1.9\nhdr_paper_white = 203\n",
            )
            .unwrap();
            for choice in [Original, Optimized] {
                let mut run = config.clone();
                run.launch.engine_build = choice;
                let ctx = LaunchContext::new(&mut run, Kind::Play).unwrap();
                let cmd = planned(&ctx, &run, root, Kind::Play, false).unwrap();
                for (key, value) in [
                    ("LARP_FRAME_WARP_MAX_DEG", "2.5"),
                    ("LARP_HDR_PAPER_WHITE", "220"),
                ] {
                    assert_eq!(std::env::var(key).unwrap(), value);
                    // Both an explicit assignment and env_remove would prevent inheritance.
                    assert!(
                        !cmd.get_envs().any(|(k, _)| k.eq_ignore_ascii_case(key)),
                        "{choice:?} {key}"
                    );
                }
            }
        },
    );
}

#[test]
fn process_status_and_batched_log_payloads() {
    let mut status = Status {
        kind: Kind::Shaders,
        active: true,
        message: "Preparing".into(),
        done: Some(1),
        total: Some(4),
        failed: false,
        cancelled: false,
        startup_error: None,
        crash: None,
    };
    assert_eq!(
        to_value(&status).unwrap(),
        json!({
            "kind": "shaders", "active": true, "message": "Preparing", "done": 1, "total": 4,
            "failed": false, "cancelled": false, "startupError": null, "crash": null
        })
    );
    status.kind = Kind::Play;
    status.active = false;
    status.message = "Failed".into();
    status.done = None;
    status.total = None;
    status.failed = true;
    for (error, wire) in [
        (StartupError::Agility, json!("agility")),
        (StartupError::EnhancedBarriers, json!("enhancedBarriers")),
        (StartupError::GameBuild, json!("gameBuild")),
        (
            StartupError::D3d12(0x80004005),
            json!({"d3d12": 2147500037_u32}),
        ),
    ] {
        status.startup_error = Some(error);
        assert_eq!(
            to_value(&status).unwrap(),
            json!({
                "kind": "play", "active": false, "message": "Failed", "done": null, "total": null,
                "failed": true, "cancelled": false, "startupError": wire, "crash": null
            })
        );
    }
    assert_eq!(to_value(Kind::Profile).unwrap(), "profile");
    let lines = [
        Line {
            source: "launcher",
            text: "Starting".into(),
        },
        Line {
            source: "stdout",
            text: "1/2".into(),
        },
        Line {
            source: "stderr",
            text: "warning".into(),
        },
    ];
    assert_eq!(
        to_value(&lines[..]).unwrap(),
        json!([
            {"source": "launcher", "text": "Starting"},
            {"source": "stdout", "text": "1/2"},
            {"source": "stderr", "text": "warning"}
        ])
    );
}
