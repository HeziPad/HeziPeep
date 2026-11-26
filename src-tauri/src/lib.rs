mod chat;
mod discovery;
mod identity;
mod node;
mod protocol;
mod ranges;
mod settings;
mod store;
mod tls;
mod transport;

use node::{Node, PeerView};
use serde::Serialize;
use settings::Settings;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use store::{Message, Store};
use tauri::{Emitter, Manager, State};

struct AppState {
    dir: PathBuf,
    identity: identity::Identity,
    profile: Option<String>,
    settings: Mutex<Settings>,
    node: Node,
}

#[derive(Serialize)]
struct SelfInfo {
    id: String,
    name: String,
    fingerprint: String,
    port: u16,
    quic_port: u16,
    ips: Vec<String>,
    os: String,
    profile: Option<String>,
}

type CmdResult<T> = Result<T, String>;

fn err(e: anyhow::Error) -> String {
    e.to_string()
}

#[tauri::command]
fn get_self(state: State<AppState>) -> SelfInfo {
    SelfInfo {
        id: state.identity.id.clone(),
        name: state.settings.lock().unwrap().display_name.clone(),
        fingerprint: state.identity.fingerprint.clone(),
        port: state.node.disc.port(),
        quic_port: state.node.transport.port(),
        ips: state.node.disc.local_ips(),
        os: std::env::consts::OS.into(),
        profile: state.profile.clone(),
    }
}

#[tauri::command]
fn get_peers(state: State<AppState>) -> Vec<PeerView> {
    state.node.peers()
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn save_settings(state: State<AppState>, settings: Settings) -> CmdResult<Settings> {
    let s = settings.normalized().map_err(err)?;
    s.save(&state.dir).map_err(|e| format!("Couldn't save settings: {e}"))?;
    state.node.disc.update_settings(s.clone());
    *state.settings.lock().unwrap() = s.clone();
    Ok(s)
}

#[tauri::command]
fn rescan(state: State<AppState>) {
    state.node.disc.rescan();
}

#[tauri::command]
fn get_messages(state: State<AppState>, peer_id: String, before_ts: Option<i64>) -> CmdResult<Vec<Message>> {
    state.node.store.messages(&peer_id, before_ts, 100).map_err(err)
}

#[tauri::command]
async fn send_message(state: State<'_, AppState>, peer_id: String, text: String) -> CmdResult<Message> {
    state.node.chat.send(&peer_id, &text).map_err(err)
}

#[tauri::command]
fn mark_read(state: State<AppState>, peer_id: String) -> CmdResult<()> {
    state.node.store.mark_read(&peer_id).map_err(err)
}

#[tauri::command]
fn set_verified(state: State<AppState>, peer_id: String, verified: bool) -> CmdResult<()> {
    state.node.store.set_verified(&peer_id, verified).map_err(err)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,heziboop_lib=info")).init();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // HEZIBOOP_PROFILE=b runs a second, independent copy (own identity, settings and history).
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
            let store = Arc::new(Store::open(&dir.join("heziboop.db"))?);
            let (h1, h2) = (app.handle().clone(), app.handle().clone());
            let node = tauri::async_runtime::block_on(Node::start(
                node::Config::default(),
                &identity,
                store,
                settings.clone(),
                move |peers| {
                    let _ = h1.emit("peers-changed", peers);
                },
                move |m| {
                    let _ = h2.emit("chat-message", m);
                },
            ))?;

            if let (Some(p), Some(w)) = (&profile, app.get_webview_window("main")) {
                let _ = w.set_title(&format!("HeziBoop ({p})"));
            }
            app.manage(AppState { dir, identity, profile, settings: Mutex::new(settings), node });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_self,
            get_peers,
            get_settings,
            save_settings,
            rescan,
            get_messages,
            send_message,
            mark_read,
            set_verified
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
