# HeziBoop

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

| | Install | Portable (no install) |
|---|---|---|
| Windows | `HeziBoop_x.y.z_x64-setup.exe` — works offline, adds the firewall rule | `HeziBoop-portable-windows-x64.zip` |
| Linux | `HeziBoop_x.y.z_amd64.deb` (`sudo apt install ./HeziBoop_*.deb`) | `HeziBoop_x.y.z_amd64.AppImage` or `HeziBoop-portable-linux-x64.tar.gz` |

**Portable mode:** if a folder named `data` sits next to the program (or next to the
`.AppImage` file), HeziBoop keeps its identity, history and settings there instead of in
your user profile. The portable downloads already include it.

**Firewall:** HeziBoop uses UDP ports **45454–45457** (finding computers) and
**45460–45463** (connections). The Windows installer allows them on private networks;
with the portable version, click *Allow* when Windows asks on first start.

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
HEZIBOOP_PROFILE=a src-tauri/target/debug/heziboop &
HEZIBOOP_PROFILE=b src-tauri/target/debug/heziboop &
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
