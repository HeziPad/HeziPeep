import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Via = "lan" | "scan" | "gossip" | "manual" | "direct";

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
  portable: boolean;
  data_dir: string;
}

export interface Settings {
  display_name: string;
  scan_ranges: string[];
  manual_peers: string[];
  multicast_ttl: number;
  download_dir: string;
  input_device: string;
  output_device: string;
  voice_processing: boolean;
}

export type CallStatus = "calling" | "ringing" | "connecting" | "active" | "ended";

export interface CallView {
  id: string;
  peer_id: string;
  outgoing: boolean;
  status: CallStatus;
  muted: boolean;
  started_ms: number | null;
  ended_reason: string | null;
  stats: { loss_pct: number; buffer_ms: number; target_ms: number; mic_level: number; rtt_ms: number } | null;
}

export interface AudioDevice {
  id: string;
  name: string;
  default: boolean;
}

export interface Message {
  id: string;
  peer_id: string;
  outgoing: boolean;
  text: string;
  ts: number;
  status: "pending" | "sent" | "received";
  read: boolean;
}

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
}

export const getSelf = () => invoke<SelfInfo>("get_self");
export const getPeers = () => invoke<Peer[]>("get_peers");
export const getSettings = () => invoke<Settings>("get_settings");
export const saveSettings = (settings: Settings) => invoke<Settings>("save_settings", { settings });
export const rescan = () => invoke<void>("rescan");
export const getMessages = (peerId: string, beforeTs?: number) =>
  invoke<Message[]>("get_messages", { peerId, beforeTs: beforeTs ?? null });
export const sendMessage = (peerId: string, text: string) => invoke<Message>("send_message", { peerId, text });
export const markRead = (peerId: string) => invoke<void>("mark_read", { peerId });
export const setVerified = (peerId: string, verified: boolean) => invoke<void>("set_verified", { peerId, verified });

export const sendFiles = (peerId: string, paths: string[]) => invoke<Transfer[]>("send_files", { peerId, paths });
export const getTransfers = (peerId: string) => invoke<Transfer[]>("get_transfers", { peerId });
export const acceptTransfer = (peerId: string, id: string) => invoke<void>("accept_transfer", { peerId, id });
export const cancelTransfer = (peerId: string, id: string) => invoke<void>("cancel_transfer", { peerId, id });
export const openTransfer = (peerId: string, id: string, reveal: boolean) =>
  invoke<void>("open_transfer", { peerId, id, reveal });

export const startCall = (peerId: string) => invoke<CallView>("start_call", { peerId });
export const acceptCall = () => invoke<void>("accept_call");
export const declineCall = () => invoke<void>("decline_call");
export const hangUp = () => invoke<void>("hang_up");
export const setMuted = (muted: boolean) => invoke<void>("set_muted", { muted });
export const getCall = () => invoke<CallView | null>("get_call");
export const listAudioDevices = () => invoke<{ inputs: AudioDevice[]; outputs: AudioDevice[] }>("list_audio_devices");
export const onCall = (cb: (c: CallView) => void): Promise<UnlistenFn> => listen<CallView>("call", (e) => cb(e.payload));

export function elapsed(fromMs: number): string {
  const s = Math.max(0, Math.floor((Date.now() - fromMs) / 1000));
  const m = Math.floor(s / 60);
  const h = Math.floor(m / 60);
  const pad = (n: number) => String(n).padStart(2, "0");
  return h ? `${h}:${pad(m % 60)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
}

export type ShareStatus = "sharing" | "offered" | "watching" | "ended";

export interface ShareView {
  id: string;
  peer_id: string;
  outgoing: boolean;
  status: ShareStatus;
  reason: string | null;
  viewers: number;
}

export const startShare = (peerId: string) => invoke<ShareView>("start_share", { peerId });
export const stopShare = () => invoke<void>("stop_share");
export const getShares = () => invoke<ShareView[]>("get_shares");
export const watchShare = (id: string) => invoke<void>("watch_share", { id });
export const screenFrame = (id: string, after: number) => invoke<ArrayBuffer>("screen_frame", { id, after });
export const onShare = (cb: (s: ShareView) => void): Promise<UnlistenFn> => listen<ShareView>("screen", (e) => cb(e.payload));

export const onTransfer = (cb: (t: Transfer) => void): Promise<UnlistenFn> =>
  listen<Transfer>("transfer", (e) => cb(e.payload));

// Status order, so a late, older update can't move an item backwards.
// (The "delivered" event can arrive before the reply to the send call that created it.)
const messageRank: Record<Message["status"], number> = { pending: 0, sent: 1, received: 1 };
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
  const i = list.findIndex((x) => x.id === t.id && x.outgoing === t.outgoing);
  if (i < 0) return [...list, t];
  if (transferRank[t.status] < transferRank[list[i].status]) return list;
  const out = list.slice();
  out[i] = t;
  return out;
}

export function size(n: number): string {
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

export const viaLabel: Record<Via, string> = {
  lan: "Same network",
  scan: "IP range scan",
  gossip: "Introduced by a peer",
  manual: "Added by you",
  direct: "Found you",
};

export const osLabel = (os: string) =>
  ({ linux: "Linux", windows: "Windows", macos: "macOS" })[os] ?? (os || "Unknown");

export function seen(secs: number): string {
  if (secs < 10) return "just now";
  if (secs < 60) return `${secs} s ago`;
  if (secs < 3600) return `${Math.floor(secs / 60)} min ago`;
  if (secs < 86400) return `${Math.floor(secs / 3600)} h ago`;
  return `${Math.floor(secs / 86400)} days ago`;
}

export function clock(ts: number): string {
  const d = new Date(ts);
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

export function day(ts: number): string {
  const d = new Date(ts);
  const today = new Date();
  const yesterday = new Date(Date.now() - 86400000);
  if (d.toDateString() === today.toDateString()) return "Today";
  if (d.toDateString() === yesterday.toDateString()) return "Yesterday";
  return d.toLocaleDateString([], { weekday: "long", day: "numeric", month: "long", year: "numeric" });
}
