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
}

export interface Settings {
  display_name: string;
  scan_ranges: string[];
  manual_peers: string[];
  multicast_ttl: number;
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
