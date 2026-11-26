mod audio;
mod chat;
mod devices;
mod discovery;
mod files;
mod identity;
mod node;
mod protocol;
mod ranges;
mod settings;
mod store;
mod tls;
mod transport;
mod voice;

use node::{Events, Node, PeerView};
use serde::Serialize;
use settings::Settings;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use store::{Message, Store, Transfer};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

struct AppState {
    dir: PathBuf,
    default_downloads: PathBuf,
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
    download_dir: String,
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
        download_dir: download_dir(&state.settings.lock().unwrap(), &state.default_downloads).to_string_lossy().to_string(),
    }
}

fn download_dir(s: &Settings, default: &Path) -> PathBuf {
    if s.download_dir.is_empty() {
        default.to_path_buf()
    } else {
        PathBuf::from(&s.download_dir)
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
    state.node.files.set_download_dir(download_dir(&s, &state.default_downloads));
    state.node.voice.set_devices(voice::Devices {
        input: s.input_device.clone(),
        output: s.output_device.clone(),
        processing: s.voice_processing,
    });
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

#[tauri::command]
async fn send_files(state: State<'_, AppState>, peer_id: String, paths: Vec<String>) -> CmdResult<Vec<Transfer>> {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    state.node.files.send_paths(&peer_id, &paths).map_err(err)
}

#[tauri::command]
fn get_transfers(state: State<AppState>, peer_id: String) -> CmdResult<Vec<Transfer>> {
    state.node.files.list(&peer_id).map_err(err)
}

#[tauri::command]
async fn accept_transfer(state: State<'_, AppState>, peer_id: String, id: String) -> CmdResult<()> {
    state.node.files.accept(&peer_id, &id).map_err(err)
}

#[tauri::command]
async fn cancel_transfer(state: State<'_, AppState>, peer_id: String, id: String) -> CmdResult<()> {
    state.node.files.cancel(&peer_id, &id).map_err(err)
}

#[tauri::command]
fn open_transfer(app: AppHandle, state: State<AppState>, peer_id: String, id: String, reveal: bool) -> CmdResult<()> {
    let path = state.node.files.path_of(&peer_id, &id).map_err(err)?;
    if !path.exists() {
        return Err("The file is no longer there.".into());
    }
    let r = if reveal {
        app.opener().reveal_item_in_dir(&path)
    } else {
        app.opener().open_path(path.to_string_lossy(), None::<&str>)
    };
    r.map_err(|e| e.to_string())
}

#[tauri::command]
async fn start_call(state: State<'_, AppState>, peer_id: String) -> CmdResult<voice::CallView> {
    state.node.voice.call(&peer_id).map_err(err)
}

#[tauri::command]
async fn accept_call(state: State<'_, AppState>) -> CmdResult<()> {
    state.node.voice.accept().await.map_err(err)
}

#[tauri::command]
async fn decline_call(state: State<'_, AppState>) -> CmdResult<()> {
    state.node.voice.decline().map_err(err)
}

#[tauri::command]
async fn hang_up(state: State<'_, AppState>) -> CmdResult<()> {
    state.node.voice.hang_up();
    Ok(())
}

#[tauri::command]
fn set_muted(state: State<AppState>, muted: bool) {
    state.node.voice.set_muted(muted);
}

#[tauri::command]
fn get_call(state: State<AppState>) -> Option<voice::CallView> {
    state.node.voice.current()
}

#[tauri::command]
async fn list_audio_devices() -> devices::DeviceList {
    tauri::async_runtime::spawn_blocking(devices::list).await.unwrap_or_default()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,heziboop_lib=info")).init();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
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
            let default_downloads = app
                .path()
                .download_dir()
                .unwrap_or_else(|_| dir.clone())
                .join(match &profile {
                    Some(p) => format!("HeziBoop ({p})"),
                    None => "HeziBoop".into(),
                });
            let (h1, h2, h3, h4) =
                (app.handle().clone(), app.handle().clone(), app.handle().clone(), app.handle().clone());
            let events = Events {
                on_peers: Box::new(move |peers| {
                    let _ = h1.emit("peers-changed", peers);
                }),
                on_message: Box::new(move |m| {
                    let _ = h2.emit("chat-message", m);
                }),
                on_transfer: Box::new(move |t| {
                    let _ = h3.emit("transfer", t);
                }),
                on_call: Box::new(move |c| {
                    let _ = h4.emit("call", c);
                }),
            };
            let node = tauri::async_runtime::block_on(Node::start(
                node::Config::default(),
                &identity,
                store,
                settings.clone(),
                download_dir(&settings, &default_downloads),
                Arc::new(devices::CpalBackend),
                events,
            ))?;

            if let (Some(p), Some(w)) = (&profile, app.get_webview_window("main")) {
                let _ = w.set_title(&format!("HeziBoop ({p})"));
            }
            app.manage(AppState { dir, default_downloads, identity, profile, settings: Mutex::new(settings), node });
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
            set_verified,
            send_files,
            get_transfers,
            accept_transfer,
            cancel_transfer,
            open_transfer,
            start_call,
            accept_call,
            decline_call,
            hang_up,
            set_muted,
            get_call,
            list_audio_devices
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
