#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// The Apple silicon runner owns Wine, saves, and the lifetime of its child
// process. Expose only its IPC commands to the Mac WebView. Keep the existing
// Windows/Linux modules at crate root so they share settings and IPC replies.
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod settings;

type Reply<T> = std::result::Result<T, String>;

fn reply<T>(result: anyhow::Result<T>) -> Reply<T> {
    result.map_err(|error| format!("{error:#}"))
}

/// The build's identity (`build.rs`), kept in the executable as
/// `PUFFIN-BUILD-ID:<id>;` for scripts/build-release.ps1 to check.
#[used]
static BUILD_ID: &str = concat!("PUFFIN-BUILD-ID:", env!("PUFFIN_BUILD_ID"), ";");

#[cfg(not(target_os = "macos"))]
include!("desktop.rs");

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
fn main() {
    std::hint::black_box(BUILD_ID);
    let builder = tauri::Builder::default().plugin(tauri_plugin_dialog::init());
    macos::configure(builder)
        .run(tauri::generate_context!())
        .expect("Puffin launcher failed to start");
}
