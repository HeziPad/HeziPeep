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
  via: Via;
  last_seen_secs: number;
}

export interface SelfInfo {
  id: string;
  name: string;
  fingerprint: string;
  port: number;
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

export const getSelf = () => invoke<SelfInfo>("get_self");
export const getPeers = () => invoke<Peer[]>("get_peers");
export const getSettings = () => invoke<Settings>("get_settings");
export const saveSettings = (settings: Settings) => invoke<Settings>("save_settings", { settings });
export const rescan = () => invoke<void>("rescan");
export const onPeers = (cb: (p: Peer[]) => void): Promise<UnlistenFn> =>
  listen<Peer[]>("peers-changed", (e) => cb(e.payload));

export const viaLabel: Record<Via, string> = {
  lan: "Same network",
  scan: "IP range scan",
  gossip: "Introduced by a peer",
  manual: "Added by you",
  direct: "Found you",
};

export const osLabel = (os: string) =>
  ({ linux: "Linux", windows: "Windows", macos: "macOS" })[os] ?? os;

export function seen(secs: number): string {
  if (secs < 10) return "just now";
  if (secs < 60) return `${secs} s ago`;
  if (secs < 3600) return `${Math.floor(secs / 60)} min ago`;
  return `${Math.floor(secs / 3600)} h ago`;
}
