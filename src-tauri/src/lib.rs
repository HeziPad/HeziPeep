mod audio;
mod capture;
mod chat;
mod control;
mod desktop;
mod devices;
mod discovery;
mod files;
mod group;
mod i18n;
mod identity;
mod node;
mod protocol;
mod screen;
mod sound;
mod profile;
mod ranges;
mod record;
mod relay;
mod settings;
mod store;
mod tls;
mod transport;
mod tray;
mod update;
mod video;
mod voice;

use node::{Events, Media, Node, PeerView};
use serde::Serialize;
use settings::Settings;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use store::{GroupMessage, Message, Store, Transfer};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_opener::OpenerExt;

struct AppState {
    dir: PathBuf,
    default_downloads: PathBuf,
    default_recordings: PathBuf,
    identity: identity::Identity,
    profile: Option<String>,
    settings: Mutex<Settings>,
    node: Node,
    desktop: desktop::Desktop,
    /// Wakes the presence loop (settings changed).
    presence_poke: Arc<tokio::sync::Notify>,
    presence: Mutex<PresenceView>,
    unread: std::sync::atomic::AtomicU32,
}

/// How others see me right now.
#[derive(Serialize, Clone, PartialEq, Eq, Default)]
struct PresenceView {
    /// `available`, `busy` or `away`.
    presence: String,
    /// Away because of no input (not chosen).
    auto_away: bool,
    /// `call`, `share` or "".
    activity: String,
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
    recordings_dir: String,
    data_dir: String,
    version: String,
    color: String,
    avatar: String,
}

type CmdResult<T> = Result<T, String>;

fn err(e: anyhow::Error) -> String {
    e.to_string()
}

#[tauri::command]
async fn get_self(state: State<'_, AppState>) -> CmdResult<SelfInfo> {
    // Copy the settings out first: holding the lock while locking it again deadlocks.
    let settings = state.settings.lock().unwrap().clone();
    Ok(SelfInfo {
        id: state.identity.id.clone(),
        name: settings.display_name.clone(),
        fingerprint: state.identity.fingerprint.clone(),
        port: state.node.disc.port(),
        quic_port: state.node.transport.port(),
        ips: state.node.disc.local_ips(),
        os: std::env::consts::OS.into(),
        profile: state.profile.clone(),
        download_dir: download_dir(&settings, &state.default_downloads).to_string_lossy().to_string(),
        recordings_dir: recordings_dir(&settings, &state.default_recordings).to_string_lossy().to_string(),
        data_dir: state.dir.to_string_lossy().to_string(),
        version: env!("CARGO_PKG_VERSION").into(),
        color: settings.color.clone(),
        avatar: settings.avatar.clone(),
    })
}

fn download_dir(s: &Settings, default: &Path) -> PathBuf {
    if s.download_dir.is_empty() {
        default.to_path_buf()
    } else {
        PathBuf::from(&s.download_dir)
    }
}

fn recordings_dir(s: &Settings, default: &Path) -> PathBuf {
    if s.recordings_dir.is_empty() {
        default.to_path_buf()
    } else {
        PathBuf::from(&s.recordings_dir)
    }
}

#[tauri::command]
async fn get_peers(state: State<'_, AppState>) -> CmdResult<Vec<PeerView>> {
    Ok(state.node.peers())
}

/// The PC's language as a code from `i18n::LANGS` (for the `system` language setting).
#[tauri::command]
async fn system_language() -> CmdResult<&'static str> {
    Ok(i18n::system().code())
}

#[tauri::command]
async fn get_settings(state: State<'_, AppState>) -> CmdResult<Settings> {
    Ok(state.settings.lock().unwrap().clone())
}

#[tauri::command]
async fn save_settings(app: AppHandle, settings: Settings) -> CmdResult<Settings> {
    apply_settings(&app, settings)
}

/// Check, save and apply new settings (from the page or the tray menu).
fn apply_settings(app: &AppHandle, settings: Settings) -> CmdResult<Settings> {
    let state = app.state::<AppState>();
    let s = settings.normalized().map_err(err)?;
    s.save(&state.dir).map_err(|e| format!("Couldn't save settings: {e}"))?;
    state.node.disc.update_settings(s.clone());
    state.node.files.set_download_dir(download_dir(&s, &state.default_downloads));
    state.node.files.set_auto_accept_images(s.auto_image_bytes());
    state.node.chat.set_receipts(s.send_receipts);
    state.node.chat.set_accept_peeps(s.accept_peeps);
    state.node.screen.set_speaker(&s.output_device);
    state.node.voice.set_devices(voice::Devices {
        input: s.input_device.clone(),
        output: s.output_device.clone(),
        processing: s.voice_processing,
    });
    *state.settings.lock().unwrap() = s.clone();
    state.presence_poke.notify_one();
    tray::sync(app, &s, state.unread.load(std::sync::atomic::Ordering::Relaxed));
    let _ = app.emit("settings-changed", &s);
    Ok(s)
}

/// A presence picked in the tray menu.
fn set_presence_from_tray(app: &AppHandle, choice: &str) {
    let mut s = app.state::<AppState>().settings.lock().unwrap().clone();
    if choice == "invisible" {
        s.invisible = !s.invisible;
    } else {
        s.presence = choice.into();
    }
    if let Err(e) = apply_settings(app, s) {
        log::warn!("tray: {e}");
    }
}

#[tauri::command]
async fn get_presence(state: State<'_, AppState>) -> CmdResult<PresenceView> {
    Ok(state.presence.lock().unwrap().clone())
}

/// Keeps what others see (busy/away/in a call/presenting) current: every 5 s and on changes.
async fn presence_loop(app: AppHandle) {
    loop {
        let state = app.state::<AppState>();
        let s = state.settings.lock().unwrap().clone();
        let idle = if s.auto_away && s.presence == "available" { state.desktop.idle_secs().await } else { None };
        let auto_away = idle.is_some_and(|i| i >= u64::from(s.away_minutes) * 60);
        let calls = state.node.voice.state();
        let in_call = calls.active.as_ref().is_some_and(|c| c.status == voice::Status::Active);
        let sharing = state.node.screen.list().iter().any(|x| x.outgoing && x.status != screen::Status::Ended);
        let view = PresenceView {
            presence: if auto_away { "away".into() } else { s.presence.clone() },
            auto_away,
            activity: match (s.auto_activity, sharing, in_call) {
                (false, ..) => "",
                (_, true, _) => "share",
                (_, _, true) => "call",
                _ => "",
            }
            .into(),
        };
        state.node.disc.set_presence(&view.presence, &s.status_text, &view.activity);
        let changed = {
            let mut cur = state.presence.lock().unwrap();
            std::mem::replace(&mut *cur, view.clone()) != view
        };
        if changed {
            let _ = app.emit("presence", &view);
        }
        let poke = state.presence_poke.clone();
        drop(state);
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
            _ = poke.notified() => {}
        }
    }
}

/// Which chat a notification opens.
#[derive(serde::Deserialize, Serialize, Clone)]
struct ChatRef {
    peer_id: Option<String>,
    group_id: Option<String>,
}

/// Show a desktop notification (the page decides when); clicking it opens `chat`.
#[tauri::command]
async fn notify(app: AppHandle, state: State<'_, AppState>, title: String, body: String, chat: Option<ChatRef>, urgent: bool) -> CmdResult<bool> {
    let a = app.clone();
    let on_click: desktop::OnClick = Arc::new(move || {
        tray::show_main(&a);
        if let Some(c) = &chat {
            let _ = a.emit("open-chat", c);
        }
    });
    let urgency = if urgent { desktop::Urgency::Critical } else { desktop::Urgency::Normal };
    Ok(state.desktop.notify(&title, &body, urgency, Some(on_click)).await)
}

/// Unread count for the tray icon.
#[tauri::command]
async fn set_unread(app: AppHandle, state: State<'_, AppState>, count: u32) -> CmdResult<()> {
    if state.unread.swap(count, std::sync::atomic::Ordering::Relaxed) != count {
        tray::set_unread(&app, count);
    }
    Ok(())
}

/// Keep a new picture of our own; returns its key, which the page then saves in the settings.
#[tauri::command]
async fn set_custom_avatar(state: State<'_, AppState>, data: Vec<u8>) -> CmdResult<String> {
    state.node.profiles.save_own(&data).map_err(err)
}

/// A custom profile picture, fetched from `peer_id` the first time.
#[tauri::command]
async fn avatar_image(state: State<'_, AppState>, key: String, peer_id: Option<String>) -> Result<tauri::ipc::Response, String> {
    // A group's picture can come from any member who is online.
    let sources: Vec<String> = match peer_id {
        Some(id) => match state.node.store.group(&id) {
            Ok(Some(g)) => g
                .members
                .iter()
                .filter(|m| m.joined && m.id != state.identity.id && state.node.disc.is_online(&m.id))
                .map(|m| m.id.clone())
                .collect(),
            _ => vec![id],
        },
        None => vec![],
    };
    let mut last = state.node.profiles.image(&key, None).await;
    for p in &sources {
        if last.is_ok() {
            break;
        }
        last = state.node.profiles.image(&key, Some(p)).await;
    }
    Ok(tauri::ipc::Response::new(last.map_err(err)?))
}

/// Nudge someone.
#[tauri::command]
async fn peep(state: State<'_, AppState>, peer_id: String) -> CmdResult<()> {
    state.node.chat.peep(&peer_id).await.map_err(err)
}

/// Shake the main window briefly (a Peep!). Not when maximized or full screen.
async fn shake(app: AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    if !w.is_visible().unwrap_or(false) || w.is_maximized().unwrap_or(true) || w.is_fullscreen().unwrap_or(true) {
        return;
    }
    let Ok(start) = w.outer_position() else { return };
    for dx in [10, -10, 8, -8, 6, -6, 3, -3, 0] {
        let _ = w.set_position(tauri::PhysicalPosition::new(start.x + dx, start.y));
        tokio::time::sleep(std::time::Duration::from_millis(35)).await;
    }
    let _ = w.set_position(start);
}

#[tauri::command]
async fn set_group_looks(state: State<'_, AppState>, group_id: String, color: String, avatar: String) -> CmdResult<group::GroupView> {
    state.node.groups.set_looks(&group_id, &color, &avatar).map_err(err)
}

/// The relay's numbers while "Relay between networks" is on.
#[tauri::command]
async fn relay_status(state: State<'_, AppState>) -> CmdResult<Option<relay::Stats>> {
    Ok(state.node.disc.relay_stats())
}

/// Save a backup of this computer's identity.
#[tauri::command]
async fn backup_identity(state: State<'_, AppState>, path: String) -> CmdResult<()> {
    let name = state.settings.lock().unwrap().display_name.clone();
    state.identity.export(Path::new(&path), &name).map_err(err)
}

/// Become the computer in a backup file, then restart.
#[tauri::command]
async fn restore_identity(app: AppHandle, state: State<'_, AppState>, path: String) -> CmdResult<()> {
    let restored = identity::import(&state.dir, Path::new(&path)).map_err(err)?;
    if restored == state.identity.id {
        return Err("That's already this computer's identity.".into());
    }
    log::info!("identity restored ({restored}); restarting");
    app.restart();
}

#[tauri::command]
async fn get_update(state: State<'_, AppState>) -> CmdResult<update::UpdateView> {
    Ok(state.node.updates.view())
}

/// The user picked an installer (with its .sig next to it) to install and pass on.
#[tauri::command]
async fn load_update_file(state: State<'_, AppState>, path: String) -> CmdResult<update::UpdateView> {
    state.node.updates.load_file(Path::new(&path)).await.map_err(err)
}

/// Start the newer installer; it closes and restarts Peeps.
#[tauri::command]
async fn install_update(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    state.node.updates.install().map_err(err)?;
    // The installer closes the app anyway; quitting first avoids its "close Peeps?" step.
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    app.exit(0);
    Ok(())
}

#[tauri::command]
async fn rescan(state: State<'_, AppState>) -> CmdResult<()> {
    state.node.disc.rescan();
    Ok(())
}

#[tauri::command]
async fn get_messages(state: State<'_, AppState>, peer_id: String, before_ts: Option<i64>) -> CmdResult<Vec<Message>> {
    state.node.store.messages(&peer_id, before_ts, 100).map_err(err)
}

#[tauri::command]
async fn send_message(state: State<'_, AppState>, peer_id: String, text: String, reply_to: Option<String>) -> CmdResult<Message> {
    state.node.chat.send(&peer_id, &text, reply_to).map_err(err)
}

#[tauri::command]
async fn mark_read(state: State<'_, AppState>, peer_id: String) -> CmdResult<()> {
    state.node.chat.mark_read(&peer_id).map_err(err)
}

/// Change one of my messages, 1:1 (`peer_id`) or in a group (`group_id`).
#[tauri::command]
async fn edit_message(state: State<'_, AppState>, peer_id: Option<String>, group_id: Option<String>, id: String, text: String) -> CmdResult<()> {
    state.node.chat.edit(peer_id.as_deref(), group_id.as_deref(), &id, &text).map_err(err)
}

#[tauri::command]
async fn delete_message(state: State<'_, AppState>, peer_id: Option<String>, group_id: Option<String>, id: String) -> CmdResult<()> {
    state.node.chat.delete(peer_id.as_deref(), group_id.as_deref(), &id).map_err(err)
}

#[tauri::command]
async fn react(state: State<'_, AppState>, peer_id: Option<String>, group_id: Option<String>, id: String, emoji: String, on: bool) -> CmdResult<()> {
    state.node.chat.react(peer_id.as_deref(), group_id.as_deref(), &id, &emoji, on).map_err(err)
}

#[tauri::command]
async fn typing(state: State<'_, AppState>, peer_id: Option<String>, group_id: Option<String>) -> CmdResult<()> {
    if !state.settings.lock().unwrap().send_typing {
        return Ok(());
    }
    state.node.chat.typing(peer_id.as_deref(), group_id.as_deref()).map_err(err)
}

#[tauri::command]
async fn search_messages(state: State<'_, AppState>, peer_id: String, query: String) -> CmdResult<Vec<Message>> {
    state.node.store.search_messages(&peer_id, &query, 200).map_err(err)
}

#[tauri::command]
async fn search_group_messages(state: State<'_, AppState>, group_id: String, query: String) -> CmdResult<Vec<GroupMessage>> {
    state.node.store.search_group_messages(&group_id, &query, 200).map_err(err)
}

/// Keep a pasted picture as a file so it can be sent like any other; returns its path.
#[tauri::command]
async fn save_pasted(state: State<'_, AppState>, name: String, data: Vec<u8>) -> CmdResult<String> {
    let dir = state.dir.join("pasted");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' }).collect();
    let path = dir.join(if safe.trim().is_empty() { "picture.png".into() } else { safe });
    std::fs::write(&path, data).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into())
}

/// A received or sent picture, to show in the chat (at most 25 MB).
#[tauri::command]
async fn picture(state: State<'_, AppState>, peer_id: String, id: String) -> Result<tauri::ipc::Response, String> {
    let path = state.node.files.path_of(&peer_id, &id).map_err(err)?;
    let len = std::fs::metadata(&path).map_err(|_| "The file is no longer there.".to_string())?.len();
    if len > 25 << 20 || !files::is_picture(&path.to_string_lossy()) {
        return Err("not a picture to show".into());
    }
    Ok(tauri::ipc::Response::new(std::fs::read(&path).map_err(|e| e.to_string())?))
}

/// (id, name) for each peer id, named as we currently know them.
fn named(state: &AppState, ids: Vec<String>) -> Vec<(String, String)> {
    let peers = state.node.peers();
    ids.into_iter()
        .map(|id| {
            let name = peers.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_else(|| "Unknown".into());
            (id, name)
        })
        .collect()
}

#[tauri::command]
async fn get_groups(state: State<'_, AppState>) -> CmdResult<Vec<group::GroupView>> {
    state.node.groups.list().map_err(err)
}

#[tauri::command]
async fn create_group(state: State<'_, AppState>, name: String, members: Vec<String>) -> CmdResult<group::GroupView> {
    let my_name = state.settings.lock().unwrap().display_name.clone();
    state.node.groups.create(&name, &my_name, &named(&state, members)).map_err(err)
}

/// `share_history`: the new members also get the last 30 days of messages.
#[tauri::command]
async fn add_group_members(
    state: State<'_, AppState>,
    group_id: String,
    members: Vec<String>,
    share_history: Option<bool>,
) -> CmdResult<group::GroupView> {
    state.node.groups.add_members(&group_id, &named(&state, members), share_history.unwrap_or(true)).map_err(err)
}

#[tauri::command]
async fn remove_group_member(state: State<'_, AppState>, group_id: String, peer_id: String) -> CmdResult<group::GroupView> {
    state.node.groups.remove_member(&group_id, &peer_id).map_err(err)
}

/// Members one of my group messages is still waiting for.
#[tauri::command]
async fn get_message_waiting(state: State<'_, AppState>, group_id: String, msg_id: String) -> CmdResult<Vec<String>> {
    state.node.groups.waiting_for(&group_id, &msg_id).map_err(err)
}

#[tauri::command]
async fn rename_group(state: State<'_, AppState>, group_id: String, name: String) -> CmdResult<group::GroupView> {
    state.node.groups.rename(&group_id, &name).map_err(err)
}

#[tauri::command]
async fn leave_group(state: State<'_, AppState>, group_id: String) -> CmdResult<group::GroupView> {
    state.node.groups.leave(&group_id).map_err(err)
}

#[tauri::command]
async fn get_group_messages(state: State<'_, AppState>, group_id: String, before_ts: Option<i64>) -> CmdResult<Vec<GroupMessage>> {
    state.node.store.group_messages(&group_id, before_ts, 100).map_err(err)
}

#[tauri::command]
async fn send_group_message(
    state: State<'_, AppState>,
    group_id: String,
    text: String,
    reply_to: Option<String>,
    mentions: Option<Vec<String>>,
) -> CmdResult<GroupMessage> {
    state.node.groups.send(&group_id, &text, reply_to, mentions.unwrap_or_default()).map_err(err)
}

#[tauri::command]
async fn mark_group_read(state: State<'_, AppState>, group_id: String) -> CmdResult<()> {
    state.node.store.mark_group_read(&group_id).map_err(err)
}

#[tauri::command]
async fn set_verified(state: State<'_, AppState>, peer_id: String, verified: bool) -> CmdResult<()> {
    state.node.store.set_verified(&peer_id, verified).map_err(err)
}

#[tauri::command]
async fn send_files(state: State<'_, AppState>, peer_id: String, paths: Vec<String>) -> CmdResult<Vec<Transfer>> {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    state.node.files.send_paths(&peer_id, &paths).map_err(err)
}

#[tauri::command]
async fn send_group_files(state: State<'_, AppState>, group_id: String, paths: Vec<String>) -> CmdResult<Vec<Transfer>> {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    state.node.files.send_to_group(&group_id, &paths).map_err(err)
}

#[tauri::command]
async fn get_group_transfers(state: State<'_, AppState>, group_id: String) -> CmdResult<Vec<Transfer>> {
    state.node.store.group_transfers(&group_id).map_err(err)
}

#[tauri::command]
async fn get_transfers(state: State<'_, AppState>, peer_id: String) -> CmdResult<Vec<Transfer>> {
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
async fn open_transfer(app: AppHandle, state: State<'_, AppState>, peer_id: String, id: String, reveal: bool) -> CmdResult<()> {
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

/// `mode`: what happens to a call I'm already in ("hold" or "end").
#[tauri::command]
async fn accept_call(state: State<'_, AppState>, mode: Option<voice::AcceptMode>) -> CmdResult<()> {
    state.node.voice.accept(mode.unwrap_or(voice::AcceptMode::Hold)).await.map_err(err)
}

#[tauri::command]
async fn swap_calls(state: State<'_, AppState>) -> CmdResult<()> {
    state.node.voice.swap().await.map_err(err)
}

#[tauri::command]
async fn end_held_call(state: State<'_, AppState>) -> CmdResult<()> {
    state.node.voice.end_held();
    Ok(())
}

#[tauri::command]
async fn ring_group_member(state: State<'_, AppState>, peer_id: String) -> CmdResult<()> {
    state.node.voice.ring(&peer_id).await.map_err(err)
}

#[tauri::command]
async fn get_call_log(state: State<'_, AppState>, peer_id: Option<String>, group_id: Option<String>) -> CmdResult<Vec<store::CallLogEntry>> {
    state.node.store.call_log(peer_id.as_deref(), group_id.as_deref()).map_err(err)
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
async fn set_muted(state: State<'_, AppState>, muted: bool) -> CmdResult<()> {
    state.node.voice.set_muted(muted);
    Ok(())
}

#[tauri::command]
async fn join_group_call(state: State<'_, AppState>, group_id: String) -> CmdResult<voice::CallView> {
    state.node.voice.join_group(&group_id).await.map_err(err)
}

#[tauri::command]
async fn get_group_calls(state: State<'_, AppState>) -> CmdResult<Vec<voice::GroupCallView>> {
    Ok(state.node.voice.group_calls())
}

#[tauri::command]
async fn get_calls(state: State<'_, AppState>) -> CmdResult<voice::CallsView> {
    Ok(state.node.voice.state())
}

#[tauri::command]
async fn list_audio_devices() -> devices::DeviceList {
    tauri::async_runtime::spawn_blocking(devices::list).await.unwrap_or_default()
}

fn viewer_label(share_id: &str) -> String {
    format!("screen-{share_id}")
}

#[tauri::command]
async fn start_share(state: State<'_, AppState>, peer_id: String, mode: Option<video::ShareMode>, sound: Option<bool>) -> CmdResult<screen::ShareView> {
    let kbps = state.settings.lock().unwrap().screen_bitrate_kbps;
    state.node.screen.start_share(&peer_id, mode.unwrap_or_default(), kbps, sound.unwrap_or(false)).await.map_err(err)
}

#[tauri::command]
async fn start_group_share(state: State<'_, AppState>, group_id: String, mode: Option<video::ShareMode>, sound: Option<bool>) -> CmdResult<screen::ShareView> {
    let kbps = state.settings.lock().unwrap().screen_bitrate_kbps;
    state.node.screen.start_group_share(&group_id, mode.unwrap_or_default(), kbps, sound.unwrap_or(false)).await.map_err(err)
}

/// Share the PC's sound with the current screen share, or stop.
#[tauri::command]
async fn set_share_sound(state: State<'_, AppState>, on: bool) -> CmdResult<()> {
    state.node.screen.set_sound(on);
    Ok(())
}

/// Volume of a watched share's sound, 0..=1.
#[tauri::command]
async fn set_watch_volume(state: State<'_, AppState>, id: String, volume: f32) -> CmdResult<()> {
    state.node.screen.set_volume(&id, volume);
    Ok(())
}

/// Mute or unmute one person in the call, for us only.
#[tauri::command]
async fn set_peer_muted(state: State<'_, AppState>, peer_id: String, muted: bool) -> CmdResult<()> {
    state.node.voice.set_peer_muted(&peer_id, muted);
    Ok(())
}

/// Switch the current share between sharp (30 fps) and smooth (60 fps).
#[tauri::command]
async fn set_share_mode(state: State<'_, AppState>, mode: video::ShareMode) -> CmdResult<()> {
    state.node.screen.set_mode(mode);
    Ok(())
}

/// Change the current share's bitrate limit (kbit/s; 0 = automatic, u32::MAX = none).
#[tauri::command]
async fn set_share_bitrate(state: State<'_, AppState>, kbps: u32) -> CmdResult<()> {
    state.node.screen.set_bitrate(kbps);
    Ok(())
}

/// Running totals for the sharing bar's stats line (None when not sharing).
#[tauri::command]
async fn share_stats(state: State<'_, AppState>) -> CmdResult<Option<screen::StatsView>> {
    Ok(state.node.screen.share_stats())
}

/// The viewer window decodes the video itself (WebCodecs) instead of getting pictures.
#[tauri::command]
async fn set_watch_packets(state: State<'_, AppState>, id: String, on: bool) -> CmdResult<()> {
    state.node.screen.set_packets(&id, on);
    Ok(())
}

/// Encoded frames received since the last call (see `Screen::packets`), as raw bytes.
#[tauri::command]
async fn screen_packets(state: State<'_, AppState>, id: String, backlog: Option<u64>) -> Result<tauri::ipc::Response, String> {
    Ok(tauri::ipc::Response::new(state.node.screen.packets(&id, backlog.unwrap_or(0))))
}

/// Running totals for the viewer window's stats line.
#[tauri::command]
async fn watch_stats(state: State<'_, AppState>, id: String) -> CmdResult<Option<screen::StatsView>> {
    Ok(state.node.screen.watch_stats(&id))
}

/// Record the current share into the recordings folder. `title`: the file name without
/// ".mp4" (the page makes it, in local time).
#[tauri::command]
async fn start_recording(state: State<'_, AppState>, title: String) -> CmdResult<screen::ShareView> {
    let dir = recordings_dir(&state.settings.lock().unwrap().clone(), &state.default_recordings);
    state.node.screen.start_recording(&dir, &title).map_err(err)
}

#[tauri::command]
async fn stop_recording(state: State<'_, AppState>) -> CmdResult<()> {
    state.node.screen.stop_recording();
    Ok(())
}

/// Show a saved recording in its folder (or play it).
#[tauri::command]
async fn open_recording(app: AppHandle, path: String, reveal: bool) -> CmdResult<()> {
    let path = PathBuf::from(path);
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
async fn stop_share(state: State<'_, AppState>) -> CmdResult<()> {
    state.node.screen.stop_share();
    Ok(())
}

/// Viewer: ask to control a share (or accept the sharer's offer).
#[tauri::command]
async fn request_control(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.node.screen.request_control(&id).await.map_err(err)
}

/// Viewer: answer the sharer's offer of control.
#[tauri::command]
async fn answer_control_offer(state: State<'_, AppState>, id: String, accept: bool) -> CmdResult<()> {
    state.node.screen.answer_control_offer(&id, accept).await.map_err(err)
}

/// Viewer: stop controlling a share (or withdraw the request).
#[tauri::command]
async fn stop_control(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.node.screen.stop_control(&id);
    Ok(())
}

/// Viewer: mouse and keyboard input for the share we control.
#[tauri::command]
async fn control_input(state: State<'_, AppState>, id: String, events: Vec<control::InputEvent>) -> CmdResult<()> {
    state.node.screen.control_input(&id, events);
    Ok(())
}

/// Sharer: allow or refuse someone who asked for control.
#[tauri::command]
async fn answer_control_request(state: State<'_, AppState>, peer_id: String, allow: bool) -> CmdResult<()> {
    state.node.screen.answer_control_request(&peer_id, allow).map_err(err)
}

/// Sharer: offer control to someone watching.
#[tauri::command]
async fn offer_control(state: State<'_, AppState>, peer_id: String) -> CmdResult<()> {
    state.node.screen.offer_control(&peer_id).map_err(err)
}

/// Sharer: take control back.
#[tauri::command]
async fn end_control(state: State<'_, AppState>) -> CmdResult<()> {
    state.node.screen.end_control();
    Ok(())
}

#[tauri::command]
async fn get_shares(state: State<'_, AppState>) -> CmdResult<Vec<screen::ShareView>> {
    Ok(state.node.screen.list())
}

/// Start receiving a share and show it in its own window.
#[tauri::command]
async fn watch_share(app: AppHandle, state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.node.screen.watch(&id).map_err(err)?;
    let label = viewer_label(&id);
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.set_focus();
        return Ok(());
    }
    let share = state.node.screen.list().into_iter().find(|s| s.id == id);
    let peer = share.as_ref().map(|s| s.peer_id.clone()).unwrap_or_default();
    let lang = i18n::lang(&state.settings.lock().unwrap().clone());
    let name = state.node.peers().into_iter().find(|p| p.id == peer).map(|p| p.name);
    let group = share.and_then(|s| s.group_id).and_then(|g| state.node.store.group(&g).ok().flatten()).map(|g| g.name);
    let title = match (name, group) {
        (None, _) => i18n::tr(lang, i18n::Key::SharedScreen).to_string(),
        (Some(name), Some(g)) => i18n::trf(lang, i18n::Key::PresentingInGroup, &[("name", &name), ("group", &g)]),
        (Some(name), None) => i18n::trf(lang, i18n::Key::PersonScreen, &[("name", &name)]),
    };
    WebviewWindowBuilder::new(&app, &label, WebviewUrl::App(format!("viewer?id={id}").into()))
        .title(title)
        .inner_size(1280.0, 760.0)
        .min_inner_size(480.0, 300.0)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The newest frame of a share, as raw bytes (empty if nothing newer than `after`).
/// Async so the multi-megabyte copy stays off the UI thread.
#[tauri::command]
async fn screen_frame(state: State<'_, AppState>, id: String, after: u32) -> Result<tauri::ipc::Response, String> {
    Ok(match state.node.screen.frame(&id, after) {
        Some(f) => tauri::ipc::Response::new(f.as_ref().clone()),
        None => tauri::ipc::Response::new(Vec::new()),
    })
}

fn startup_error(app: &tauri::App, e: &dyn std::fmt::Display) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    log::error!("startup failed: {e}");
    app.dialog()
        .message(i18n::trf(i18n::system(), i18n::Key::CouldntStart, &[("e", &e.to_string())]))
        .kind(MessageDialogKind::Error)
        .title("Peeps")
        .blocking_show();
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,peeps_lib=info")).init();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .on_window_event(|window, event| {
            // With a tray icon, closing the main window only hides it.
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    let app = window.app_handle();
                    if let Some(state) = app.try_state::<AppState>() {
                        let s = state.settings.lock().unwrap().clone();
                        if s.close_to_tray && app.tray_by_id("main").is_some() {
                            api.prevent_close();
                            let _ = window.hide();
                            if !s.tray_hint_shown {
                                let app = app.clone();
                                tauri::async_runtime::spawn(async move {
                                    let state = app.state::<AppState>();
                                    let a = app.clone();
                                    let open: desktop::OnClick = Arc::new(move || tray::show_main(&a));
                                    let l = i18n::lang(&s);
                                    state.desktop.notify(i18n::tr(l, i18n::Key::StillRunningTitle), i18n::tr(l, i18n::Key::StillRunningBody), desktop::Urgency::Normal, Some(open)).await;
                                    let mut s = state.settings.lock().unwrap().clone();
                                    s.tray_hint_shown = true;
                                    drop(state);
                                    let _ = apply_settings(&app, s);
                                });
                            }
                        }
                    }
                }
            }
            // Closing a viewer window stops receiving that share.
            if let WindowEvent::Destroyed = event {
                if let Some(id) = window.label().strip_prefix("screen-") {
                    if let Some(state) = window.app_handle().try_state::<AppState>() {
                        state.node.screen.unwatch(id);
                    }
                }
            }
        })
        .setup(|app| {
            let r = setup(app);
            if let Err(e) = &r {
                startup_error(app, e);
            }
            r
        })
        .invoke_handler(tauri::generate_handler![
            get_self,
            get_peers,
            get_settings,
            system_language,
            save_settings,
            edit_message,
            delete_message,
            react,
            typing,
            search_messages,
            search_group_messages,
            save_pasted,
            picture,
            peep,
            set_group_looks,
            get_presence,
            notify,
            set_unread,
            set_custom_avatar,
            avatar_image,
            relay_status,
            rescan,
            backup_identity,
            restore_identity,
            get_update,
            load_update_file,
            install_update,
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
            get_calls,
            swap_calls,
            end_held_call,
            ring_group_member,
            get_call_log,
            list_audio_devices,
            start_share,
            set_share_mode,
            set_peer_muted,
            set_share_sound,
            set_watch_volume,
            set_share_bitrate,
            share_stats,
            watch_stats,
            set_watch_packets,
            screen_packets,
            stop_share,
            start_recording,
            stop_recording,
            open_recording,
            request_control,
            answer_control_offer,
            stop_control,
            control_input,
            answer_control_request,
            offer_control,
            end_control,
            get_shares,
            watch_share,
            screen_frame,
            get_groups,
            create_group,
            add_group_members,
            remove_group_member,
            get_message_waiting,
            rename_group,
            leave_group,
            get_group_messages,
            send_group_message,
            mark_group_read,
            send_group_files,
            get_group_transfers,
            join_group_call,
            get_group_calls,
            start_group_share
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    // PEEPS_PROFILE=b runs a second, independent copy (own identity, settings and history).
    let profile = std::env::var("PEEPS_PROFILE")
        .ok()
        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    let mut dir = app.path().app_config_dir()?;
    if let Some(p) = &profile {
        dir = dir.join("profiles").join(p);
    }
    std::fs::create_dir_all(&dir)?;

    let identity = identity::Identity::load_or_create(&dir)?;
    let settings = Settings::load(&dir);
    let store = Arc::new(Store::open(&dir.join("peeps.db"))?);
    let default_downloads = app
        .path()
        .download_dir()
        .unwrap_or_else(|_| dir.clone())
        .join(match &profile {
            Some(p) => format!("Peeps ({p})"),
            None => "Peeps".into(),
        });
    let default_recordings = app
        .path()
        .video_dir()
        .unwrap_or_else(|_| default_downloads.clone())
        .join(match &profile {
            Some(p) => format!("Peeps ({p})"),
            None => "Peeps".into(),
        });
    let (h6, h7, h8) = (app.handle().clone(), app.handle().clone(), app.handle().clone());
    let (h12, h13, h14, h15) = (app.handle().clone(), app.handle().clone(), app.handle().clone(), app.handle().clone());
    let (h9, h10, h11) = (app.handle().clone(), app.handle().clone(), app.handle().clone());
    let (h1, h2, h3, h4, h5) = (
        app.handle().clone(),
        app.handle().clone(),
        app.handle().clone(),
        app.handle().clone(),
        app.handle().clone(),
    );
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
            if c.status == voice::Status::Ended {
                let _ = h4.emit("call-ended", c);
            }
        }),
        on_calls: Box::new(move |c| {
            let _ = h9.emit("calls", c);
        }),
        on_call_log: Box::new(move |e| {
            let _ = h10.emit("call-log", e);
        }),
        on_update: Box::new(move |u| {
            let _ = h11.emit("update", u);
        }),
        on_group_calls: Box::new(move |g| {
            let _ = h8.emit("group-calls", g);
        }),
        on_share: Box::new(move |s| {
            let _ = h5.emit("screen", s);
            // Close the viewer window when the share ends.
            if s.status == screen::Status::Ended {
                if let Some(w) = h5.get_webview_window(&viewer_label(&s.id)) {
                    let _ = w.close();
                }
            }
        }),
        on_recording: Box::new(move |r| {
            let _ = h12.emit("recording", r);
        }),
        on_group: Box::new(move |g| {
            let _ = h6.emit("group", g);
        }),
        on_group_message: Box::new(move |m| {
            let _ = h7.emit("group-message", m);
        }),
        on_chat_read: Box::new(move |peer_id, ts| {
            let _ = h13.emit("chat-read", serde_json::json!({ "peer_id": peer_id, "ts": ts }));
        }),
        on_typing: Box::new(move |peer_id, group_id| {
            let _ = h14.emit("typing", serde_json::json!({ "peer_id": peer_id, "group_id": group_id }));
        }),
        on_peep: Box::new(move |peer_id| {
            let _ = h15.emit("peep", peer_id);
            let s = h15.state::<AppState>().settings.lock().unwrap().clone();
            if s.shake_on_peep && s.presence != "busy" {
                tauri::async_runtime::spawn(shake(h15.clone()));
            }
        }),
    };
    let node = tauri::async_runtime::block_on(Node::start(
        node::Config { update_dir: dir.join("updates"), avatar_dir: dir.join("avatars"), ..node::Config::default() },
        &identity,
        store,
        settings.clone(),
        download_dir(&settings, &default_downloads),
        Media { audio: Arc::new(devices::CpalBackend), screen: Arc::new(capture::SystemSource), sound: Arc::new(sound::SystemSound), control: control::system() },
        events,
    ))?;

    app.manage(AppState {
        dir,
        default_downloads,
        default_recordings,
        identity,
        profile,
        settings: Mutex::new(settings.clone()),
        node,
        desktop: desktop::Desktop::default(),
        presence_poke: Arc::new(tokio::sync::Notify::new()),
        presence: Mutex::new(PresenceView { presence: settings.presence.clone(), ..Default::default() }),
        unread: std::sync::atomic::AtomicU32::new(0),
    });
    tray::sync(app.handle(), &settings, 0);
    {
        let state = app.state::<AppState>();
        state.node.files.set_auto_accept_images(settings.auto_image_bytes());
        state.node.chat.set_receipts(settings.send_receipts);
        state.node.chat.set_accept_peeps(settings.accept_peeps);
    }
    tauri::async_runtime::spawn(presence_loop(app.handle().clone()));
    // Create the window last: its page calls commands that need the state above.
    WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
        .title(match &app.state::<AppState>().profile {
            Some(p) => format!("Peeps {} ({p})", env!("CARGO_PKG_VERSION")),
            None => format!("Peeps {}", env!("CARGO_PKG_VERSION")),
        })
        .inner_size(1100.0, 720.0)
        .min_inner_size(640.0, 420.0)
        .build()?;
    Ok(())
}
