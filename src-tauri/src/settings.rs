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
    /// Where received files go. Empty = Downloads/HeziPeep.
    pub download_dir: String,
    /// Where share recordings go. Empty = Videos/HeziPeep.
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
    /// Use the profile color for buttons and highlights.
    pub accent_from_color: bool,
    /// Show other people's pictures (off = initials only).
    pub show_pictures: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let host = gethostname::gethostname().to_string_lossy().trim().to_string();
        Self {
            display_name: if host.is_empty() { "My computer".into() } else { host },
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
            accent_from_color: true,
            show_pictures: true,
        }
    }
}

impl Settings {
    pub fn load(dir: &Path) -> Self {
        let loaded = std::fs::read_to_string(dir.join(FILE))
            .ok()
            .and_then(|t| serde_json::from_str::<Settings>(&t).ok())
            .unwrap_or_default();
        // Drop anything invalid rather than refusing to start.
        loaded.clone().normalized().unwrap_or_else(|e| {
            log::warn!("ignoring invalid settings: {e}");
            Settings::default()
        })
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
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            self.theme = "system".into();
        }
        Ok(self)
    }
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
    fn normalizes() {
        let s = Settings {
            display_name: "  Hezi ".into(),
            scan_ranges: vec![" 10.0.2.0/24".into(), "".into(), "10.0.2.0/24".into()],
            manual_peers: vec!["server.local".into(), "10.0.3.4:45455".into()],
            multicast_ttl: 0,
            ..Settings::default()
        }
        .normalized()
        .unwrap();
        assert_eq!(s.display_name, "Hezi");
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
        assert!(!old.onboarded && old.show_pictures && old.accent_from_color);
        assert!(Settings { color: "red".into(), ..base.clone() }.normalized().is_err());
        assert!(Settings { avatar: "x:1".into(), ..base.clone() }.normalized().is_err());
        let s = Settings { color: " #12ABEF".into(), avatar: "b:fox".into(), ..base.clone() }.normalized().unwrap();
        assert_eq!(s.color, "#12abef");
    }
}
