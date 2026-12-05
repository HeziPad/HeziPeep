//! User settings, stored as settings.json in the app config dir.

use crate::{discovery, ranges};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FILE: &str = "settings.json";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    pub display_name: String,
    /// Ranges on other subnets to probe, e.g. `10.0.2.0/24`.
    pub scan_ranges: Vec<String>,
    /// Computers to always try, as `ip`, `host` or `host:port`.
    pub manual_peers: Vec<String>,
    /// Hops multicast beacons may cross. 1 = this subnet only.
    pub multicast_ttl: u32,
    /// Where received files go. Empty = Downloads/Peeps.
    pub download_dir: String,
    /// Where share recordings go. Empty = Videos/Peeps.
    pub recordings_dir: String,
    /// Microphone/speaker device ids; empty = system default.
    pub input_device: String,
    pub output_device: String,
    /// Echo cancellation, noise suppression and automatic gain in calls.
    pub voice_processing: bool,
    /// Incoming calls show without sound or flashing (and are logged as missed if not answered).
    pub do_not_disturb: bool,
    /// Appear offline to others; messages and calls still work.
    pub invisible: bool,
    /// Bitrate limit for new screen shares in kbit/s: 0 = automatic (about 5 Mbit/s at
    /// 1080p), `u32::MAX` = no limit.
    pub screen_bitrate_kbps: u32,
    /// Relay between networks that can't reach each other (see `relay.rs`). Only for the one
    /// PC that all of them can reach.
    pub relay: bool,
    /// Profile color `#rrggbb`; empty = picked from the device id.
    pub color: String,
    /// Profile picture key (see `profile.rs`); empty = initials.
    pub avatar: String,
    /// The welcome window was finished or skipped.
    pub onboarded: bool,
    /// `system`, `light` or `dark`.
    pub theme: String,
    /// UI language: `system` (follow the PC) or a code from `i18n::LANGS` (`en`, `he`).
    pub language: String,
    /// Use the profile color for buttons and highlights.
    pub accent_from_color: bool,
    /// Show other people's pictures (off = initials only).
    pub show_pictures: bool,
    /// A faint pattern behind the messages (off = plain color).
    pub chat_pattern: bool,
    /// `available`, `busy` (no ringing, no notifications) or `away`. Replaces `do_not_disturb`.
    pub presence: String,
    /// A short status like "At lunch" (empty = none).
    pub status_text: String,
    /// Show "Away" after `away_minutes` without mouse or keyboard input.
    pub auto_away: bool,
    pub away_minutes: u32,
    /// Show "In a call" / "Presenting" to others automatically.
    pub auto_activity: bool,
    /// Desktop notifications: all of them, then per kind.
    pub notifications: bool,
    pub notify_messages: bool,
    pub notify_groups: bool,
    pub notify_files: bool,
    pub notify_calls: bool,
    /// Show the message text in notifications (off = only who wrote).
    pub notify_preview: bool,
    /// Flash the taskbar button when something arrives.
    pub flash_taskbar: bool,
    /// Icon in the system tray (notification area).
    pub tray: bool,
    /// Closing the window keeps Peeps running in the tray.
    pub close_to_tray: bool,
    /// The "still running in the tray" hint was shown once.
    pub tray_hint_shown: bool,
    /// Chats (peer or group ids) whose notifications are muted.
    pub muted_chats: Vec<String>,
    /// Tell people when I read their messages (off = I don't see theirs either).
    pub send_receipts: bool,
    /// Show "typing…" to the other side.
    pub send_typing: bool,
    /// Accept pictures up to `auto_images_mb` without asking.
    pub auto_accept_images: bool,
    pub auto_images_mb: u32,
    /// Show received pictures in the chat.
    pub inline_images: bool,
    /// Show emoji reactions under messages.
    pub show_reactions: bool,
    /// Sounds (master switch), their volume 0–100, and each kind.
    pub sounds: bool,
    pub sound_volume: u32,
    pub sound_message: bool,
    pub sound_sent: bool,
    /// `chirp`, `classic`, `marimba` or `none`.
    pub ringtone: String,
    /// Someone joins or leaves a call I'm in.
    pub sound_calls: bool,
    pub sound_peep: bool,
    /// Let people Peep! me (off = theirs are refused and they're told so).
    pub accept_peeps: bool,
    pub shake_on_peep: bool,
    pub notify_peeps: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            display_name: host_name(),
            scan_ranges: vec![],
            manual_peers: vec![],
            multicast_ttl: 1,
            download_dir: String::new(),
            recordings_dir: String::new(),
            input_device: String::new(),
            output_device: String::new(),
            voice_processing: true,
            do_not_disturb: false,
            invisible: false,
            screen_bitrate_kbps: crate::video::BITRATE_AUTO,
            relay: false,
            color: String::new(),
            avatar: String::new(),
            onboarded: false,
            theme: "system".into(),
            language: "system".into(),
            accent_from_color: true,
            show_pictures: true,
            chat_pattern: true,
            presence: "available".into(),
            status_text: String::new(),
            auto_away: true,
            away_minutes: 10,
            auto_activity: true,
            notifications: true,
            notify_messages: true,
            notify_groups: true,
            notify_files: true,
            notify_calls: true,
            notify_preview: true,
            flash_taskbar: true,
            tray: true,
            // GNOME without the AppIndicator extension shows no tray icon: closing must quit there.
            close_to_tray: cfg!(windows),
            tray_hint_shown: false,
            muted_chats: vec![],
            send_receipts: true,
            send_typing: true,
            auto_accept_images: true,
            auto_images_mb: 10,
            inline_images: true,
            show_reactions: true,
            sounds: true,
            sound_volume: 70,
            sound_message: true,
            sound_sent: false,
            ringtone: "chirp".into(),
            sound_calls: true,
            sound_peep: true,
            accept_peeps: true,
            shake_on_peep: true,
            notify_peeps: true,
        }
    }
}

impl Settings {
    /// Pictures up to this many bytes are accepted without asking (0 = off).
    pub fn auto_image_bytes(&self) -> u64 {
        if self.auto_accept_images { u64::from(self.auto_images_mb) << 20 } else { 0 }
    }

    pub fn load(dir: &Path) -> Self {
        let loaded = std::fs::read_to_string(dir.join(FILE))
            .ok()
            .and_then(|t| serde_json::from_str::<Settings>(&t).ok())
            .unwrap_or_else(Settings::fresh);
        // Drop anything invalid rather than refusing to start.
        loaded.clone().normalized().unwrap_or_else(|e| {
            log::warn!("ignoring invalid settings: {e}");
            Settings::fresh()
        })
    }

    /// Settings for a first start: named after the person using the computer. Not `Default`,
    /// which runs on every load (`#[serde(default)]`) and must stay cheap.
    pub fn fresh() -> Self {
        Self { display_name: user_name().unwrap_or_else(host_name), ..Self::default() }
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::write(dir.join(FILE), serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Trim, dedupe and validate. The error message is shown to the user.
    pub fn normalized(mut self) -> Result<Self> {
        self.display_name = self.display_name.trim().to_string();
        if self.display_name.is_empty() {
            bail!("Your name can't be empty.");
        }
        if self.display_name.chars().count() > 64 {
            bail!("Your name can be at most 64 characters.");
        }
        use crate::video::{BITRATE_AUTO, BITRATE_UNLIMITED};
        if !matches!(self.screen_bitrate_kbps, BITRATE_AUTO | BITRATE_UNLIMITED | 500..=200_000) {
            bail!("The screen sharing bitrate must be between 0.5 and 200 Mbit/s.");
        }
        self.scan_ranges = dedupe(self.scan_ranges);
        for r in &self.scan_ranges {
            if let Err(e) = ranges::expand(r) {
                bail!("IP range “{r}”: {e}.");
            }
        }
        self.manual_peers = dedupe(self.manual_peers);
        for m in &self.manual_peers {
            if let Err(e) = discovery::parse_manual(m) {
                bail!("Computer “{m}”: {e}.");
            }
        }
        self.multicast_ttl = self.multicast_ttl.clamp(1, 32);
        self.download_dir = self.download_dir.trim().to_string();
        if !self.download_dir.is_empty() && !Path::new(&self.download_dir).is_absolute() {
            bail!("The download folder must be a full path.");
        }
        self.recordings_dir = self.recordings_dir.trim().to_string();
        if !self.recordings_dir.is_empty() && !Path::new(&self.recordings_dir).is_absolute() {
            bail!("The recordings folder must be a full path.");
        }
        self.color = self.color.trim().to_lowercase();
        if !crate::profile::valid_color(&self.color) {
            bail!("The color must look like #12abef.");
        }
        if !crate::profile::valid_avatar(&self.avatar) {
            bail!("Unknown profile picture.");
        }
        // "Do not disturb" became "Busy".
        if self.do_not_disturb {
            self.do_not_disturb = false;
            self.presence = "busy".into();
        }
        if !matches!(self.presence.as_str(), "available" | "busy" | "away") {
            self.presence = "available".into();
        }
        self.status_text = self.status_text.trim().chars().filter(|c| !c.is_control()).take(80).collect();
        self.away_minutes = self.away_minutes.clamp(1, 240);
        self.auto_images_mb = self.auto_images_mb.clamp(1, 500);
        self.sound_volume = self.sound_volume.min(100);
        if !matches!(self.ringtone.as_str(), "chirp" | "classic" | "marimba" | "none") {
            self.ringtone = "chirp".into();
        }
        self.muted_chats = dedupe(self.muted_chats);
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            self.theme = "system".into();
        }
        if self.language != "system" && !crate::i18n::LANGS.contains(&self.language.as_str()) {
            self.language = "system".into();
        }
        Ok(self)
    }
}

fn host_name() -> String {
    let host = gethostname::gethostname().to_string_lossy().trim().to_string();
    if host.is_empty() { "My computer".into() } else { host }
}

/// The account's full name, else its login name; no admin rights needed (Linux: the passwd
/// entry; Windows: `GetUserNameExW`, then `GetUserNameW`). Bounded: on a domain PC that can't
/// reach its domain controller the full-name lookup can stall.
fn user_name() -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let clean = |s: String| {
            let s = s.trim().to_string();
            (!s.is_empty() && !s.eq_ignore_ascii_case("unknown")).then_some(s)
        };
        let name = whoami::fallible::realname()
            .ok()
            .and_then(clean)
            .or_else(|| whoami::fallible::username().ok().and_then(clean))
            .map(|s| s.chars().take(64).collect::<String>());
        let _ = tx.send(name);
    });
    rx.recv_timeout(std::time::Duration::from_secs(2)).ok().flatten()
}

fn dedupe(v: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in v {
        let s = s.trim().to_string();
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_start_is_named_after_the_user() {
        let dir = std::env::temp_dir().join(format!("peeps-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Settings::load(&dir);
        assert!(!s.display_name.is_empty());
        if let Some(u) = user_name() {
            assert_eq!(s.display_name, u);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalizes() {
        let s = Settings {
            display_name: "  Dana ".into(),
            scan_ranges: vec![" 10.0.2.0/24".into(), "".into(), "10.0.2.0/24".into()],
            manual_peers: vec!["server.local".into(), "10.0.3.4:45455".into()],
            multicast_ttl: 0,
            ..Settings::default()
        }
        .normalized()
        .unwrap();
        assert_eq!(s.display_name, "Dana");
        assert_eq!(s.scan_ranges, vec!["10.0.2.0/24"]);
        assert_eq!(s.multicast_ttl, 1);
    }

    #[test]
    fn rejects_bad_input() {
        let base = Settings::default();
        assert!(Settings { display_name: " ".into(), ..base.clone() }.normalized().is_err());
        assert!(Settings { scan_ranges: vec!["10.0.0.0/8".into()], ..base.clone() }.normalized().is_err());
        assert!(Settings { manual_peers: vec!["host:notaport".into()], ..base.clone() }.normalized().is_err());
        assert!(Settings { screen_bitrate_kbps: 100, ..base.clone() }.normalized().is_err());
        for kbps in [0, 2_000, 50_000, u32::MAX] {
            assert!(Settings { screen_bitrate_kbps: kbps, ..base.clone() }.normalized().is_ok());
        }
        // Settings saved by older versions have no bitrate: automatic.
        let old: Settings = serde_json::from_str(r#"{"display_name":"A"}"#).unwrap();
        assert_eq!(old.screen_bitrate_kbps, 0);
        // …and haven't seen the welcome window yet; new switches are on.
        assert!(!old.onboarded && old.show_pictures && old.accent_from_color && old.chat_pattern);
        assert!(Settings { color: "red".into(), ..base.clone() }.normalized().is_err());
        assert!(Settings { avatar: "x:1".into(), ..base.clone() }.normalized().is_err());
        let s = Settings { color: " #12ABEF".into(), avatar: "b:fox".into(), ..base.clone() }.normalized().unwrap();
        assert_eq!(s.color, "#12abef");
        let s = Settings { do_not_disturb: true, away_minutes: 0, presence: "x".into(), ..base.clone() }.normalized().unwrap();
        assert_eq!((s.presence.as_str(), s.do_not_disturb, s.away_minutes), ("busy", false, 1));
        assert_eq!(Settings { status_text: "a\nb".repeat(50), ..base.clone() }.normalized().unwrap().status_text.chars().count(), 80);
    }
}
