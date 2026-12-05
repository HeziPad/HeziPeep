import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { fmtAgo, fmtDate, fmtTime, t, type Key } from "$lib/i18n/index.svelte";

export type Via = "lan" | "scan" | "gossip" | "manual" | "direct" | "relay";

export interface Peer {
  id: string;
  name: string;
  os: string;
  ip: string;
  addr: string;
  online: boolean;
  via: Via | null;
  last_seen_secs: number;
  known: boolean;
  verified: boolean;
  fingerprint: string | null;
  unread: number;
  /** Newest message, file or call received from them (ms, 0 = none): chats sort by it. */
  last_in: number;
  /** The version they run, while online. */
  version: string | null;
  /** Profile color ("" = from the id, see `colorOf`) and picture key ("" = initials). */
  color: string;
  avatar: string;
  /** "busy" | "away" | "" (available); status text; "call" | "share" | "". Empty while offline. */
  presence: string;
  status: string;
  activity: string;
}

export interface SelfInfo {
  id: string;
  name: string;
  fingerprint: string;
  port: number;
  quic_port: number;
  ips: string[];
  os: string;
  profile: string | null;
  download_dir: string;
  /** Where recordings of my shares go (the setting, or the default). */
  recordings_dir: string;
  data_dir: string;
  version: string;
  color: string;
  avatar: string;
}

/** Whether version `a` (like "0.3.4") is older than `b`. */
export function olderVersion(a: string, b: string): boolean {
  const pa = a.split(".").map(Number);
  const pb = b.split(".").map(Number);
  for (let i = 0; i < 3; i++) {
    if ((pa[i] ?? 0) !== (pb[i] ?? 0)) return (pa[i] ?? 0) < (pb[i] ?? 0);
  }
  return false;
}

export interface Settings {
  display_name: string;
  scan_ranges: string[];
  manual_peers: string[];
  multicast_ttl: number;
  download_dir: string;
  /** Where recordings of my shares go; "" = Videos/Peeps. */
  recordings_dir: string;
  input_device: string;
  output_device: string;
  voice_processing: boolean;
  /** Incoming calls show without ring sound or flashing. */
  do_not_disturb: boolean;
  /** Appear offline to others (messages and calls still work). */
  invisible: boolean;
  /** Bitrate limit for new screen shares, kbit/s: 0 = automatic, BITRATE_UNLIMITED = none. */
  screen_bitrate_kbps: number;
  /** This PC relays between networks that can't reach each other (e.g. separate VLANs). */
  relay: boolean;
  /** Profile color "#rrggbb" ("" = from the device id). */
  color: string;
  /** Profile picture: "" initials, "b:<name>" built-in, "c:<hash>" own picture. */
  avatar: string;
  /** The welcome window was finished or skipped. */
  onboarded: boolean;
  theme: "system" | "light" | "dark";
  /** UI language: "system" (the PC's) or a code from `LANGUAGES`. */
  language: string;
  /** Use the profile color for buttons and highlights. */
  accent_from_color: boolean;
  /** Show other people's pictures (off = initials). */
  show_pictures: boolean;
  /** A faint pattern behind the messages. */
  chat_pattern: boolean;
  /** Chosen presence; "busy" = no ringing and no pop-ups. */
  presence: "available" | "busy" | "away";
  /** Like "At lunch" (≤ 80 characters). */
  status_text: string;
  auto_away: boolean;
  away_minutes: number;
  /** Show "In a call" / "Presenting" automatically. */
  auto_activity: boolean;
  notifications: boolean;
  notify_messages: boolean;
  notify_groups: boolean;
  notify_files: boolean;
  notify_calls: boolean;
  notify_preview: boolean;
  flash_taskbar: boolean;
  tray: boolean;
  close_to_tray: boolean;
  tray_hint_shown: boolean;
  /** Peer or group ids whose notifications are muted. */
  muted_chats: string[];
  /** Tell people when I read their messages (off: I don't see theirs either). */
  send_receipts: boolean;
  send_typing: boolean;
  auto_accept_images: boolean;
  auto_images_mb: number;
  inline_images: boolean;
  show_reactions: boolean;
  sounds: boolean;
  sound_volume: number;
  sound_message: boolean;
  sound_sent: boolean;
  ringtone: "chirp" | "classic" | "marimba" | "none";
  sound_calls: boolean;
  sound_peep: boolean;
  accept_peeps: boolean;
  shake_on_peep: boolean;
  notify_peeps: boolean;
}

/** Nudge someone: their window shakes and peeps. */
export const peep = (peerId: string) => invoke<void>("peep", { peerId });
export const onPeep = (cb: (peerId: string) => void) => listen<string>("peep", (e) => cb(e.payload));
export const setGroupLooks = (groupId: string, color: string, avatar: string) =>
  invoke<Group>("set_group_looks", { groupId, color, avatar });

/** How others see me right now (the chosen presence, or away after no input). */
export interface PresenceView {
  presence: "available" | "busy" | "away";
  auto_away: boolean;
  activity: "" | "call" | "share";
}

export const getPresence = () => invoke<PresenceView>("get_presence");
export const onPresence = (cb: (p: PresenceView) => void) => listen<PresenceView>("presence", (e) => cb(e.payload));
export const onSettingsChanged = (cb: (s: Settings) => void) => listen<Settings>("settings-changed", (e) => cb(e.payload));
/** A notification was clicked: open this chat. */
export const onOpenChat = (cb: (c: { peer_id: string | null; group_id: string | null }) => void) =>
  listen<{ peer_id: string | null; group_id: string | null }>("open-chat", (e) => cb(e.payload));
export const notify = (title: string, body: string, chat: { peer_id?: string; group_id?: string } | null, urgent = false) =>
  invoke<boolean>("notify", { title, body, chat, urgent });
export const setUnread = (count: number) => invoke<void>("set_unread", { count });

/** Words for a presence: what a person is doing, or their mood. */
export function presenceLabel(presence: string, activity = "", online = true): string {
  if (!online) return t("presence.offline");
  if (activity === "call") return t("presence.inCall");
  if (activity === "share") return t("presence.presenting");
  if (presence === "busy") return t("presence.busy");
  if (presence === "away") return t("presence.away");
  return t("presence.available");
}

/** Ready-made status texts, in the UI language. */
export const statusPresets = () =>
  (["status.meeting", "status.lunch", "status.break", "status.home", "status.backSoon", "status.focusing"] as const).map((k) => t(k));

/** Profile colors to choose from (all readable with white text). */
export const PALETTE = [
  "#2f6fde", "#1d8fb8", "#138a7e", "#3f9a3a", "#8a8a1e", "#b8780b",
  "#e07a1f", "#d9482b", "#e0457b", "#c2408f", "#7c5cff", "#5b6b7d",
];

/** Someone's color: their choice, or one picked from their id (stable everywhere). */
export function colorOf(id: string, color?: string | null): string {
  if (color) return color;
  let h = 0;
  for (const c of id) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return PALETTE[h % PALETTE.length];
}

function rgbOf(hex: string): [number, number, number] | null {
  const m = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  if (!m) return null;
  const n = parseInt(m[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}
const hexOf = (c: number[]) => "#" + c.map((v) => Math.round(v).toString(16).padStart(2, "0")).join("");
const mixRgb = (a: number[], b: number[], t: number) => a.map((v, i) => v + (b[i] - v) * t);
function luminance(c: number[]): number {
  const [r, g, b] = c.map((v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
const contrast = (a: number, b: number) => (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);

/** A person's color as the app accent: the fill, a version readable as text on the
 *  theme's surfaces, and the text color to put on the fill. */
export function accentFrom(color: string, dark: boolean): { accent: string; strong: string; on: string } | null {
  const c = rgbOf(color);
  if (!c) return null;
  const white = [255, 255, 255], black = [0, 0, 0];
  const fill = dark ? mixRgb(c, white, 0.2) : c;
  const surface = luminance(dark ? [41, 36, 29] : white);
  // Darken (light theme) or lighten (dark theme) until it reads as text on the panel.
  let strong = fill;
  for (let t = 0.1; contrast(luminance(strong), surface) < 4.5 && t <= 1; t += 0.1) strong = mixRgb(fill, dark ? white : black, t);
  const on = contrast(luminance(fill), 1) >= contrast(luminance(fill), luminance([42, 33, 24])) ? "#ffffff" : "#2a2118";
  return { accent: hexOf(fill), strong: hexOf(strong), on };
}

/** Up to two letters for a name: "Dana Levi" → "DL", "reception" → "R". */
export function initials(name: string): string {
  const words = name.trim().split(/[\s._-]+/).filter(Boolean);
  if (!words.length) return "?";
  const first = [...words[0]][0] ?? "?";
  const second = words.length > 1 ? [...words[words.length - 1]][0] ?? "" : "";
  return (first + second).toUpperCase();
}

const avatarUrls = new Map<string, Promise<string | null>>();

/** A custom picture as an object URL (fetched from `peerId` the first time); null if unavailable. */
export function avatarUrl(key: string, peerId?: string | null): Promise<string | null> {
  let p = avatarUrls.get(key);
  if (!p) {
    p = invoke<ArrayBuffer>("avatar_image", { key, peerId: peerId ?? null })
      .then((b) => URL.createObjectURL(new Blob([b])))
      .catch(() => {
        // Try again later (they may come online).
        setTimeout(() => avatarUrls.delete(key), 30_000);
        return null;
      });
    avatarUrls.set(key, p);
  }
  return p;
}

/** Keep a new picture of my own (JPEG/PNG bytes); returns its key for the settings. */
export const setCustomAvatar = (data: Uint8Array) => invoke<string>("set_custom_avatar", { data: Array.from(data) });

export interface RelayStats {
  clients: number;
  packets: number;
  bytes: number;
}

export type CallStatus = "calling" | "ringing" | "connecting" | "active" | "ended";

export interface CallView {
  id: string;
  /** 1:1: the other person. Group: who rang you (may be empty). */
  peer_id: string;
  group_id: string | null;
  /** Everyone else in the call, how loud they are right now (0..1), and whether they put it on hold. */
  /** `muted`: you muted them (only you stop hearing them). */
  participants: { id: string; level: number; held: boolean; muted: boolean }[];
  outgoing: boolean;
  status: CallStatus;
  muted: boolean;
  started_ms: number | null;
  ended_reason: string | null;
  stats: {
    loss_pct: number; buffer_ms: number; target_ms: number; mic_level: number; rtt_ms: number;
    /** False: no microphone (or it delivers nothing), so you can only listen. */
    mic_ok: boolean;
  } | null;
}

/** All your calls: the one you're talking in, one on hold, and one ringing. */
export interface Calls {
  active: CallView | null;
  held: CallView | null;
  waiting: CallView | null;
}

export type CallOutcome = "answered" | "missed" | "declined" | "no_answer" | "busy" | "canceled" | "failed" | "peep";

/** A call that ended, shown in the chat with that person or group. */
export interface CallLogEntry {
  id: string;
  /** 1:1: the other person. Group: who rang you ("" if you started or joined it yourself). */
  peer_id: string;
  /** "" for 1:1. */
  group_id: string;
  outgoing: boolean;
  outcome: CallOutcome;
  ts: number;
  duration_ms: number;
  read: boolean;
}

export interface AudioDevice {
  id: string;
  name: string;
  default: boolean;
}

/** Who reacted to a message with one emoji (device ids, mine included). */
export interface Reaction {
  emoji: string;
  by: string[];
}

export interface Message {
  id: string;
  peer_id: string;
  outgoing: boolean;
  text: string;
  ts: number;
  /** "read": they saw it (only with read receipts on both sides). */
  status: "pending" | "sent" | "read" | "received";
  read: boolean;
  /** The message this answers ("" = none). */
  reply_to: string;
  /** The text after the last edit (null = never edited). */
  edited_text: string | null;
  edited_ts: number;
  deleted: boolean;
  reactions: Reaction[];
}

/** What a message says now (after edits). */
export const shownText = (m: { text: string; edited_text: string | null; deleted: boolean }) =>
  m.deleted ? "" : m.edited_text ?? m.text;

export type TransferStatus = "pending" | "offered" | "transferring" | "done" | "declined" | "canceled" | "failed";

export interface Transfer {
  id: string;
  peer_id: string;
  outgoing: boolean;
  name: string;
  size: number;
  bytes: number;
  status: TransferStatus;
  ts: number;
  path: string;
  error: string | null;
  rate: number;
  /** Sent within a group ("" for 1:1). A file you sent to a group has one entry per member, same id. */
  group_id: string;
}

export const getSelf = () => invoke<SelfInfo>("get_self");
export const getPeers = () => invoke<Peer[]>("get_peers");
export const getSettings = () => invoke<Settings>("get_settings");
export const saveSettings = (settings: Settings) => invoke<Settings>("save_settings", { settings });
export const rescan = () => invoke<void>("rescan");
export const relayStatus = () => invoke<RelayStats | null>("relay_status");
/** Updates passed between computers on the LAN (signed Windows installers). */
export interface UpdateInfo {
  /** The running version. */
  current: string;
  /** The newest installer this computer holds and passes on. */
  held: string | null;
  /** The computer it came from (null: loaded from a file). */
  from: string | null;
  /** Newer than the running version, and installable here (Windows). */
  can_install: boolean;
}
export const getUpdate = () => invoke<UpdateInfo>("get_update");
/** An installer file from a release; its .sig must be next to it. */
export const loadUpdateFile = (path: string) => invoke<UpdateInfo>("load_update_file", { path });
/** Run the newer installer; Peeps closes and restarts. */
export const installUpdate = () => invoke<void>("install_update");
export const onUpdate = (cb: (u: UpdateInfo) => void): Promise<UnlistenFn> => listen<UpdateInfo>("update", (e) => cb(e.payload));

/** Save this computer's identity to a file (whoever has it can appear as this computer). */
export const backupIdentity = (path: string) => invoke<void>("backup_identity", { path });
/** Become the computer in a backup file; the app restarts. */
export const restoreIdentity = (path: string) => invoke<void>("restore_identity", { path });
export const getMessages = (peerId: string, beforeTs?: number) =>
  invoke<Message[]>("get_messages", { peerId, beforeTs: beforeTs ?? null });
export const sendMessage = (peerId: string, text: string, replyTo: string | null = null) =>
  invoke<Message>("send_message", { peerId, text, replyTo });

/** Where a message lives: a 1:1 chat or a group. */
export type ChatScope = { peerId: string; groupId?: undefined } | { groupId: string; peerId?: undefined };
const scopeArgs = (c: ChatScope) => ({ peerId: c.peerId ?? null, groupId: c.groupId ?? null });
export const editMessage = (c: ChatScope, id: string, text: string) => invoke<void>("edit_message", { ...scopeArgs(c), id, text });
export const deleteMessage = (c: ChatScope, id: string) => invoke<void>("delete_message", { ...scopeArgs(c), id });
export const react = (c: ChatScope, id: string, emoji: string, on: boolean) => invoke<void>("react", { ...scopeArgs(c), id, emoji, on });
export const sendTyping = (c: ChatScope) => invoke<void>("typing", scopeArgs(c));
export const searchMessages = (peerId: string, query: string) => invoke<Message[]>("search_messages", { peerId, query });
export const searchGroupMessages = (groupId: string, query: string) => invoke<GroupMessage[]>("search_group_messages", { groupId, query });
/** Keep pasted picture bytes as a file; returns its path (send it with sendFiles). */
export const savePasted = (name: string, data: Uint8Array) => invoke<string>("save_pasted", { name, data: Array.from(data) });
export const onChatRead = (cb: (e: { peer_id: string; ts: number }) => void) =>
  listen<{ peer_id: string; ts: number }>("chat-read", (e) => cb(e.payload));
export const onTyping = (cb: (e: { peer_id: string; group_id: string | null }) => void) =>
  listen<{ peer_id: string; group_id: string | null }>("typing", (e) => cb(e.payload));

const pictureUrls = new Map<string, Promise<string | null>>();
/** A sent or received picture as an object URL (null if it can't be shown). */
export function pictureUrl(peerId: string, id: string): Promise<string | null> {
  const key = `${peerId}/${id}`;
  let p = pictureUrls.get(key);
  if (!p) {
    p = invoke<ArrayBuffer>("picture", { peerId, id })
      .then((b) => URL.createObjectURL(new Blob([b])))
      .catch(() => {
        pictureUrls.delete(key);
        return null;
      });
    pictureUrls.set(key, p);
  }
  return p;
}
export const isPicture = (name: string) => /\.(png|jpe?g|gif|webp|bmp)$/i.test(name);
export const markRead = (peerId: string) => invoke<void>("mark_read", { peerId });
export const setVerified = (peerId: string, verified: boolean) => invoke<void>("set_verified", { peerId, verified });

export const sendFiles = (peerId: string, paths: string[]) => invoke<Transfer[]>("send_files", { peerId, paths });
export const getTransfers = (peerId: string) => invoke<Transfer[]>("get_transfers", { peerId });
export const acceptTransfer = (peerId: string, id: string) => invoke<void>("accept_transfer", { peerId, id });
export const cancelTransfer = (peerId: string, id: string) => invoke<void>("cancel_transfer", { peerId, id });
export const openTransfer = (peerId: string, id: string, reveal: boolean) =>
  invoke<void>("open_transfer", { peerId, id, reveal });

export const startCall = (peerId: string) => invoke<CallView>("start_call", { peerId });
/** `mode`: what happens to the call you're in, if any. */
export const acceptCall = (mode: "hold" | "end" = "hold") => invoke<void>("accept_call", { mode });
export const declineCall = () => invoke<void>("decline_call");
export const hangUp = () => invoke<void>("hang_up");
export const setMuted = (muted: boolean) => invoke<void>("set_muted", { muted });
/** Stop or start hearing one person in the call (only you; they and others are unaffected). */
export const setPeerMuted = (peerId: string, muted: boolean) => invoke<void>("set_peer_muted", { peerId, muted });
export const getCalls = () => invoke<Calls>("get_calls");
/** Switch between the call you're in and the one on hold. */
export const swapCalls = () => invoke<void>("swap_calls");
export const endHeldCall = () => invoke<void>("end_held_call");
/** Ring a group member into your group call. */
export const ringGroupMember = (peerId: string) => invoke<void>("ring_group_member", { peerId });
export const getCallLog = (target: { peerId?: string; groupId?: string }) =>
  invoke<CallLogEntry[]>("get_call_log", { peerId: target.peerId ?? null, groupId: target.groupId ?? null });
export const onCallLog = (cb: (e: CallLogEntry) => void): Promise<UnlistenFn> =>
  listen<CallLogEntry>("call-log", (e) => cb(e.payload));

/** How a call-log line reads, from your side. */
/** `name`: the other person (used for Peeps; null = unknown). */
export function callLogText(e: CallLogEntry, group: boolean, name: string | null = null): string {
  if (e.outcome === "peep") {
    if (e.outgoing) return name ? t("log.youPeeped", { name }) : t("log.youPeepedThem");
    return t("log.peepedYou", { name: name ?? t("common.they") });
  }
  const dur = e.duration_ms > 0 ? ` · ${duration(e.duration_ms)}` : "";
  switch (e.outcome) {
    case "answered":
      return t(group ? (e.outgoing ? "log.outgoingGroupCall" : "log.incomingGroupCall") : e.outgoing ? "log.outgoingCall" : "log.incomingCall") + dur;
    case "missed": return t(group ? "log.missedGroupCall" : "log.missedCall");
    case "declined": return e.outgoing ? t("log.theyDeclined") : t(group ? "log.youDeclinedGroupCall" : "log.youDeclinedCall");
    case "no_answer": return t("log.noAnswer");
    case "busy": return t("log.otherCall");
    case "canceled": return t("log.canceled");
    default: return t("log.failed");
  }
}
export const listAudioDevices = () => invoke<{ inputs: AudioDevice[]; outputs: AudioDevice[] }>("list_audio_devices");
/** A call going on in one of your groups that you're not in. */
export interface GroupCall {
  group_id: string;
  id: string;
  participants: string[];
}

export const joinGroupCall = (groupId: string) => invoke<CallView>("join_group_call", { groupId });
export const getGroupCalls = () => invoke<GroupCall[]>("get_group_calls");
export const onGroupCalls = (cb: (c: GroupCall[]) => void): Promise<UnlistenFn> =>
  listen<GroupCall[]>("group-calls", (e) => cb(e.payload));
export const onCalls = (cb: (c: Calls) => void): Promise<UnlistenFn> => listen<Calls>("calls", (e) => cb(e.payload));
/** A call ended (with `ended_reason`). */
export const onCallEnded = (cb: (c: CallView) => void): Promise<UnlistenFn> =>
  listen<CallView>("call-ended", (e) => cb(e.payload));

export function elapsed(fromMs: number): string {
  return duration(Date.now() - fromMs);
}

/** A length of time as m:ss or h:mm:ss. */
export function duration(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(s / 60);
  const h = Math.floor(m / 60);
  const pad = (n: number) => String(n).padStart(2, "0");
  return h ? `${h}:${pad(m % 60)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
}

export type ShareStatus = "sharing" | "offered" | "watching" | "ended";
/** "sharp": 30 fps, crisp text. "smooth": up to 60 fps. Same bitrate either way. */
export type ShareMode = "sharp" | "smooth";

export interface ShareView {
  id: string;
  /** Incoming: who is sharing. Outgoing 1:1: who you share with. Outgoing group: "". */
  peer_id: string;
  group_id: string | null;
  outgoing: boolean;
  status: ShareStatus;
  reason: string | null;
  viewers: number;
  /** Outgoing: the current mode. */
  mode: ShareMode;
  /** Outgoing: bitrate limit in kbit/s (0 = automatic, BITRATE_UNLIMITED = none). */
  bitrate_kbps: number;
  /** Outgoing: the PC's sound is shared too. */
  sound: boolean;
  /** Incoming: you may ask to control it. Outgoing: it can be controlled (Windows). */
  can_control: boolean;
  /** Incoming: where you are with controlling it. Outgoing: the controller's state. */
  control: ControlStatus;
  /** Outgoing: who controls it. */
  controller: string | null;
  /** Outgoing: who you offered control to (waiting for their answer). */
  control_offer: string | null;
  /** Outgoing: people asking for control, oldest first. */
  control_requests: string[];
  /** Outgoing: who is watching. */
  watchers: string[];
  /** Outgoing: you're recording it. Incoming: the sharer is recording it. */
  recording: boolean;
}

/** A recording of my share that finished (the `recording` event). */
export interface RecordingView {
  share_id: string;
  /** 1:1: who I shared with. Group: "". */
  peer_id: string;
  group_id: string | null;
  /** Files saved: more than one if the shared window changed size while recording. */
  files: string[];
  /** Why it stopped early, or why nothing was saved. */
  error: string | null;
}

/** "paused": the sharer is using their own mouse or keyboard right now. */
export type ControlStatus = "none" | "requested" | "offered" | "active" | "paused";

/** Input for a share you control. Positions are fractions of the picture; keys are
 * `KeyboardEvent.code`; wheel in 120ths of a notch, positive = down/right. */
export type InputEvent =
  | { t: "move"; x: number; y: number }
  | { t: "button"; b: number; down: boolean }
  | { t: "wheel"; dx: number; dy: number }
  | { t: "key"; code: string; down: boolean };

export const BITRATE_UNLIMITED = 4294967295;
/** Choices for the screen sharing bitrate limit (kbit/s). */
export const BITRATE_OPTIONS: { kbps: number; readonly label: string }[] = [0, 2000, 5000, 10000, 20000, 50000, BITRATE_UNLIMITED].map(
  (kbps) => ({
    kbps,
    get label() {
      return kbps === 0 ? t("bitrate.auto") : kbps === BITRATE_UNLIMITED ? t("bitrate.unlimited") : t("bitrate.mbps", { n: kbps / 1000 });
    },
  }),
);

/** Running totals from the sharer (`shareStats`) or a viewer (`watchStats`); the UI makes
 * rates from two readings. Sharer: in = captured, out = sent, dropped = over the bitrate,
 * busy = converting + encoding. Viewer: in = received, out = decoded, dropped = decoder behind. */
export interface StreamStats {
  frames_in: number;
  frames_out: number;
  dropped: number;
  bytes: number;
  busy_us: number;
  busy_n: number;
  /** Keyframes made (sharer) or received (viewer). */
  keys: number;
  /** Viewer: times it dropped frames to start over at a keyframe. */
  restarts: number;
  /** Sharer: time spent waiting for viewers (network or decoding), µs. */
  wait_us: number;
  /** Viewer: packets lost on the connection so far, and its round-trip time. */
  lost_packets: number;
  rtt_ms: number;
  /** Viewer: the share's sound is playing. */
  sound: boolean;
}
export const shareStats = () => invoke<StreamStats | null>("share_stats");
export const watchStats = (id: string) => invoke<StreamStats | null>("watch_stats", { id });
export const setShareBitrate = (kbps: number) => invoke<void>("set_share_bitrate", { kbps });
/** The viewer window decodes the H.264 itself (WebCodecs) instead of getting pictures. */
export const setWatchPackets = (id: string, on: boolean) => invoke<void>("set_watch_packets", { id, on });
/** Encoded frames since the last call: `[seq u32 LE][flags u8][len u32 LE][data]` each.
 * `backlog`: frames given to this window that it hasn't shown yet (the sharer waits for
 * slow viewers by it). */
export const screenPackets = (id: string, backlog: number) => invoke<ArrayBuffer>("screen_packets", { id, backlog });

/** Per-second rates from two readings taken `secs` apart. */
export function statRates(a: StreamStats, b: StreamStats, secs: number) {
  const n = b.busy_n - a.busy_n;
  return {
    fpsIn: Math.round((b.frames_in - a.frames_in) / secs),
    fpsOut: Math.round((b.frames_out - a.frames_out) / secs),
    dropped: Math.round((b.dropped - a.dropped) / secs),
    mbps: ((b.bytes - a.bytes) * 8) / 1e6 / secs,
    busyMs: n > 0 ? (b.busy_us - a.busy_us) / n / 1000 : 0,
    keys: Math.round((b.keys - a.keys) / secs),
    restarts: b.restarts - a.restarts,
    waitMs: Math.round((b.wait_us - a.wait_us) / 1000 / secs),
    lost: Math.round((b.lost_packets - a.lost_packets) / secs),
    rttMs: b.rtt_ms,
  };
}
export const fmtMbps = (m: number) => (m < 10 ? m.toFixed(1) : String(Math.round(m)));

/** The mode new shares start in: the one last chosen on the sharing bar. */
export const preferredShareMode = (): ShareMode => (localStorage.getItem("shareMode") === "smooth" ? "smooth" : "sharp");
/** Whether new shares include the PC's sound: the last choice on the sharing bar. */
export const preferredShareSound = () => localStorage.getItem("shareSound") === "on";
export const startShare = (peerId: string) =>
  invoke<ShareView>("start_share", { peerId, mode: preferredShareMode(), sound: preferredShareSound() });
export const startGroupShare = (groupId: string) =>
  invoke<ShareView>("start_group_share", { groupId, mode: preferredShareMode(), sound: preferredShareSound() });
export const setShareSound = (on: boolean) => {
  localStorage.setItem("shareSound", on ? "on" : "off");
  return invoke<void>("set_share_sound", { on });
};
/** Volume of a watched share's sound, 0..1. */
export const setWatchVolume = (id: string, volume: number) => invoke<void>("set_watch_volume", { id, volume });
export const setShareMode = (mode: ShareMode) => {
  localStorage.setItem("shareMode", mode);
  return invoke<void>("set_share_mode", { mode });
};

export const stopShare = () => invoke<void>("stop_share");
/** Record my current share into the recordings folder, as `title`.mp4. */
export const startRecording = (title: string) => invoke<ShareView>("start_recording", { title });
export const stopRecording = () => invoke<void>("stop_recording");
/** Play a saved recording, or show it in its folder. */
export const openRecording = (path: string, reveal: boolean) => invoke<void>("open_recording", { path, reveal });
export const onRecording = (cb: (r: RecordingView) => void): Promise<UnlistenFn> =>
  listen<RecordingView>("recording", (e) => cb(e.payload));
/** A file name for a recording: what it is and when it started (local time). */
export function recordingTitle(what: string, d = new Date()): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${what} ${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}-${p(d.getMinutes())}`;
}
/** Viewer: ask to control a share (accepts an open offer). */
export const requestControl = (id: string) => invoke<void>("request_control", { id });
export const answerControlOffer = (id: string, accept: boolean) => invoke<void>("answer_control_offer", { id, accept });
/** Viewer: stop controlling (or withdraw the request). */
export const stopControl = (id: string) => invoke<void>("stop_control", { id });
export const controlInput = (id: string, events: InputEvent[]) => invoke<void>("control_input", { id, events });
/** Sharer: allow or refuse someone who asked for control. */
export const answerControlRequest = (peerId: string, allow: boolean) => invoke<void>("answer_control_request", { peerId, allow });
export const offerControl = (peerId: string) => invoke<void>("offer_control", { peerId });
/** Sharer: take control back. */
export const endControl = () => invoke<void>("end_control");
export const getShares = () => invoke<ShareView[]>("get_shares");
export const watchShare = (id: string) => invoke<void>("watch_share", { id });
export const screenFrame = (id: string, after: number) => invoke<ArrayBuffer>("screen_frame", { id, after });
export const onShare = (cb: (s: ShareView) => void): Promise<UnlistenFn> => listen<ShareView>("screen", (e) => cb(e.payload));

export const onTransfer = (cb: (t: Transfer) => void): Promise<UnlistenFn> =>
  listen<Transfer>("transfer", (e) => cb(e.payload));

// Status order, so a late, older update can't move an item backwards.
// (The "delivered" event can arrive before the reply to the send call that created it.)
const messageRank: Record<Message["status"], number> = { pending: 0, sent: 1, read: 2, received: 1 };
const transferRank: Record<TransferStatus, number> = {
  pending: 0, offered: 1, transferring: 2, done: 3, declined: 3, canceled: 3, failed: 3,
};

/** Insert or update `item` in `list`, ignoring updates that are older than what we have. */
export function mergeMessage(list: Message[], m: Message): Message[] {
  const i = list.findIndex((x) => x.id === m.id && x.outgoing === m.outgoing);
  if (i < 0) return [...list, m];
  if (messageRank[m.status] < messageRank[list[i].status]) return list;
  const out = list.slice();
  out[i] = m;
  return out;
}

export function mergeTransfer(list: Transfer[], t: Transfer): Transfer[] {
  const i = list.findIndex((x) => x.id === t.id && x.outgoing === t.outgoing && x.peer_id === t.peer_id);
  if (i < 0) return [...list, t];
  if (transferRank[t.status] < transferRank[list[i].status]) return list;
  const out = list.slice();
  out[i] = t;
  return out;
}

/** A byte count, like 2.3 MB. Isolated left-to-right (U+2066…U+2069) so a right-to-left
 *  sentence around it doesn't turn it into "MB 2.3". */
export function size(n: number): string {
  return `\u2066${sizeText(n)}\u2069`;
}

function sizeText(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v < 10 ? v.toFixed(1) : Math.round(v)} ${units[i]}`;
}

export const onPeers = (cb: (p: Peer[]) => void): Promise<UnlistenFn> =>
  listen<Peer[]>("peers-changed", (e) => cb(e.payload));
export const onMessage = (cb: (m: Message) => void): Promise<UnlistenFn> =>
  listen<Message>("chat-message", (e) => cb(e.payload));

/** How a peer was found, in words. */
export const viaLabel = (via: Via) => t(`via.${via}` as Key);

export const osLabel = (os: string) =>
  ({ linux: "Linux", windows: "Windows", macos: "macOS" })[os] ?? (os || t("os.unknown"));

export const seen = (secs: number) => fmtAgo(secs);

export const clock = (ts: number) => fmtTime(ts);

export function day(ts: number): string {
  const d = new Date(ts);
  const today = new Date();
  const yesterday = new Date(Date.now() - 86400000);
  if (d.toDateString() === today.toDateString()) return t("time.today");
  if (d.toDateString() === yesterday.toDateString()) return t("time.yesterday");
  return fmtDate(ts);
}

// ---- groups ----

export interface GroupMember {
  id: string;
  name: string;
  joined: boolean;
}

export interface Group {
  id: string;
  name: string;
  /** Everyone currently in the group, including you. */
  members: GroupMember[];
  /** Whether you are still in it. */
  joined: boolean;
  unread: number;
  last_ts: number;
  /** Newest message, file or call received from someone else (ms, 0 = none): chats sort by it. */
  last_in: number;
  /** Its color and picture, like a person's ("" = from its id / initials). */
  color: string;
  avatar: string;
}

export interface GroupMessage {
  group_id: string;
  id: string;
  sender: string;
  outgoing: boolean;
  text: string;
  ts: number;
  read: boolean;
  /** Outgoing: members it was sent to, and how many still haven't got it. */
  recipients: number;
  pending: number;
  reply_to: string;
  /** Members it mentions (device ids). */
  mentions: string[];
  edited_text: string | null;
  edited_ts: number;
  deleted: boolean;
  reactions: Reaction[];
}

export const getGroups = () => invoke<Group[]>("get_groups");
export const createGroup = (name: string, members: string[]) => invoke<Group>("create_group", { name, members });
/** `shareHistory`: the new people also get the last 30 days of messages. */
export const addGroupMembers = (groupId: string, members: string[], shareHistory = true) =>
  invoke<Group>("add_group_members", { groupId, members, shareHistory });
/** Take someone out of a group (e.g. an old identity after a reinstall). */
export const removeGroupMember = (groupId: string, peerId: string) =>
  invoke<Group>("remove_group_member", { groupId, peerId });
/** Members one of your group messages is still waiting for. */
export const getMessageWaiting = (groupId: string, msgId: string) =>
  invoke<string[]>("get_message_waiting", { groupId, msgId });
export const renameGroup = (groupId: string, name: string) => invoke<Group>("rename_group", { groupId, name });
export const leaveGroup = (groupId: string) => invoke<Group>("leave_group", { groupId });
export const getGroupMessages = (groupId: string, beforeTs?: number) =>
  invoke<GroupMessage[]>("get_group_messages", { groupId, beforeTs: beforeTs ?? null });
export const sendGroupMessage = (groupId: string, text: string, replyTo: string | null = null, mentions: string[] = []) =>
  invoke<GroupMessage>("send_group_message", { groupId, text, replyTo, mentions });
export const sendGroupFiles = (groupId: string, paths: string[]) =>
  invoke<Transfer[]>("send_group_files", { groupId, paths });
export const getGroupTransfers = (groupId: string) => invoke<Transfer[]>("get_group_transfers", { groupId });
export const markGroupRead = (groupId: string) => invoke<void>("mark_group_read", { groupId });
export const onGroup = (cb: (g: Group) => void): Promise<UnlistenFn> => listen<Group>("group", (e) => cb(e.payload));
export const onGroupMessage = (cb: (m: GroupMessage) => void): Promise<UnlistenFn> =>
  listen<GroupMessage>("group-message", (e) => cb(e.payload));

/** Insert or update a group message; delivery only moves forward (pending never goes back up). */
export function mergeGroupMessage(list: GroupMessage[], m: GroupMessage): GroupMessage[] {
  const i = list.findIndex((x) => x.id === m.id);
  if (i < 0) return [...list, m];
  if (m.pending > list[i].pending) return list;
  const out = list.slice();
  out[i] = m;
  return out;
}
