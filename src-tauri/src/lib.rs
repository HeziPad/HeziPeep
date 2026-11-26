mod discovery;
mod identity;
mod protocol;
mod ranges;
mod settings;

use discovery::{Discovery, Peer};
use serde::Serialize;
use settings::Settings;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{Emitter, Manager, State};

struct AppState {
    dir: PathBuf,
    identity: identity::Identity,
    profile: Option<String>,
    settings: Mutex<Settings>,
    disc: Discovery,
}

#[derive(Serialize)]
struct SelfInfo {
    id: String,
    name: String,
    fingerprint: String,
    port: u16,
    ips: Vec<String>,
    os: String,
    profile: Option<String>,
}

#[tauri::command]
fn get_self(state: State<AppState>) -> SelfInfo {
    SelfInfo {
        id: state.identity.id.clone(),
        name: state.settings.lock().unwrap().display_name.clone(),
        fingerprint: state.identity.fingerprint.clone(),
        port: state.disc.port(),
        ips: state.disc.local_ips(),
        os: std::env::consts::OS.into(),
        profile: state.profile.clone(),
    }
}

#[tauri::command]
fn get_peers(state: State<AppState>) -> Vec<Peer> {
    state.disc.peers()
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn save_settings(state: State<AppState>, settings: Settings) -> Result<Settings, String> {
    let s = settings.normalized().map_err(|e| e.to_string())?;
    s.save(&state.dir).map_err(|e| format!("Couldn't save settings: {e}"))?;
    state.disc.update_settings(s.clone());
    *state.settings.lock().unwrap() = s.clone();
    Ok(s)
}

#[tauri::command]
fn rescan(state: State<AppState>) {
    state.disc.rescan();
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,heziboop_lib=info")).init();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // HEZIBOOP_PROFILE=b runs a second, independent copy (own identity and settings).
            let profile = std::env::var("HEZIBOOP_PROFILE")
                .ok()
                .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
            let mut dir = app.path().app_config_dir()?;
            if let Some(p) = &profile {
                dir = dir.join("profiles").join(p);
            }
            std::fs::create_dir_all(&dir)?;

            let identity = identity::Identity::load_or_create(&dir)?;
            let settings = Settings::load(&dir);
            let handle = app.handle().clone();
            let disc = tauri::async_runtime::block_on(Discovery::start(
                discovery::Config::default(),
                identity.id.clone(),
                settings.clone(),
                move |peers| {
                    let _ = handle.emit("peers-changed", peers);
                },
            ))?;

            if let (Some(p), Some(w)) = (&profile, app.get_webview_window("main")) {
                let _ = w.set_title(&format!("HeziBoop ({p})"));
            }
            app.manage(AppState { dir, identity, profile, settings: Mutex::new(settings), disc });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![get_self, get_peers, get_settings, save_settings, rescan])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
