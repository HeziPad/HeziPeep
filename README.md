# HeziPeep

An offline messenger for local networks: find the other computers, chat, send files,
make voice calls and share your screen — with no internet and no server.

- **Finds computers automatically** on the same network, and on other subnets through
  IP ranges you enter, computers you add by name or address, and peers introducing each other.
- **Chat** with history; messages to offline computers are delivered when they come back.
- **File transfer** with accept/decline, progress, resume after interruptions, and cancel.
- **Voice calls** with echo cancellation and noise suppression (Opus).
- **Screen sharing** of a screen or a window (H.264), shown in its own window.
- **Encrypted**: every computer has its own key; keys are checked on every connection.

Runs on **Linux** (Wayland and X11) and **Windows 10/11**. On macOS it builds, but
sharing your own screen isn't supported yet.

## Download

Every push builds the apps on GitHub: open **Actions → Build → the latest run →
Artifacts**. Tagged versions (`v0.2.0`, …) are also published under **Releases**.

| | File | Notes |
|---|---|---|
| Windows | `HeziPeep_x.y.z_x64-setup.exe` (~7 MB) | Use this one. Needs Microsoft WebView2, which Windows 11 and updated Windows 10 already have. |
| Windows | `HeziPeep_x.y.z_x64-setup-offline-full.exe` (~290 MB) | Same app, plus WebView2 for PCs that lack it and have no internet. |
| Linux | `HeziPeep_x.y.z_amd64.deb` | `sudo apt install ./HeziPeep_*.deb` (Ubuntu/Debian) |
| Linux | `HeziPeep_x.y.z_amd64.AppImage` | Other distributions: `chmod +x` and run. |

**Installing** needs administrator rights (like BeeBEEP): HeziPeep is installed for all users in
Program Files, and the installer adds Windows Firewall rules so other computers can reach it.

**Firewall:** HeziPeep uses UDP ports **45454–45457** (finding computers) and
**45460–45463** (connections). The Windows installer allows them on every network type
(rules "HeziPeep (Discovery UDP-In)", "HeziPeep (Connections UDP-In)" and "HeziPeep (Out)").

**Networks:** computers find each other on the same network, and on other subnets that are
routed to it (add their IP range in Settings). A computer behind a hotspot or home router (NAT),
for example a laptop on a Windows Mobile Hotspot, can't be reached from the network outside it:
put all computers on the same network, or all on the same hotspot.

**Updating:** run the new installer over the old one; your chats, groups and identity are kept.
Or let computers update each other: on one computer open Settings → Updates → *Load update
file…* and pick `HeziPeep_x.y.z_x64-setup.exe` (with its `.sig` file from the release in the same
folder). The others get it over the network and show *Install now*. Only installers signed by the
HeziPeep release key are accepted.

**Your identity:** other computers know yours by its identity, not its name. Back it up in
Settings → Your identity, and restore it after a reinstall or on a new computer; groups then
recognize you again and send you their recent messages. Keep the file safe: anyone with it can
appear as your computer. Uninstalling with *Delete the application data* gives the computer a new
identity.

**Groups:** messages are passed on by any member, so they arrive even if the sender is offline by
then. Any member can add or remove people; new members can get the last 30 days of chat.

## Building from source

Requirements: [Rust](https://rustup.rs), [Node.js](https://nodejs.org) (LTS), CMake and
NASM, plus on Linux:

```sh
sudo apt install libwebkit2gtk-4.1-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev \
  libpipewire-0.3-dev libasound2-dev clang libxdo-dev nasm
```

and on Windows the Visual Studio C++ Build Tools.

```sh
npm install
npm run tauri dev                      # run while developing
npm run tauri build -- --bundles deb   # Linux package (or appimage / nsis on Windows)
cd src-tauri && cargo test             # tests
```

To try two copies on one machine, give each its own profile:

```sh
HEZIPEEP_PROFILE=a src-tauri/target/debug/hezipeep &
HEZIPEEP_PROFILE=b src-tauri/target/debug/hezipeep &
```

Manual checks with real hardware (skipped by default):
`cargo test real_devices -- --ignored --nocapture` (microphone/speakers),
`cargo test real_screen_capture -- --ignored --nocapture` (screen capture, Linux),
`cargo test bench_1080p -- --ignored --nocapture` (encoder speed).

## How it works

Tauri app: all networking and media are in Rust (`src-tauri/src`), the UI is Svelte (`src`).

| Module | Does |
|---|---|
| `discovery.rs` | UDP multicast/broadcast beacons, IP-range probes, gossip, manual peers |
| `transport.rs`, `tls.rs` | One QUIC connection per peer, mutual TLS with self-signed Ed25519 keys (pinned on first use) |
| `chat.rs`, `store.rs` | Messages with an outbox, SQLite history |
| `files.rs` | Offer/accept, receiver-pulled streams with resume |
| `audio.rs`, `devices.rs`, `voice.rs` | Echo cancellation (sonora), Opus, jitter buffer, cpal devices, call signaling |
| `capture.rs`, `video.rs`, `screen.rs` | Portal + PipeWire (Linux) / Graphics Capture (Windows), openh264, share streams |
