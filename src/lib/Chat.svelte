<script lang="ts">
  import Avatar from "$lib/Avatar.svelte";
  import MuteButton from "$lib/MuteButton.svelte";
  import { onMount, tick } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import FileCard from "$lib/FileCard.svelte";
  import CallLogLine from "$lib/CallLogLine.svelte";
  import { presenceLabel,
    clock, day, getCallLog, onCallLog, type CallLogEntry, getMessages, mergeMessage, mergeTransfer, getTransfers, markRead, onMessage, onTransfer, osLabel, seen, sendFiles, sendMessage,
    olderVersion, setVerified, startCall, startShare, viaLabel, type Message, type Peer, type SelfInfo, type Transfer,
  } from "$lib/api";

  /** `canCall`: false while you already have a call going and another on hold. */
  let { peer, me, canCall, sharing, onChange, muted, onToggleMute }: {
    peer: Peer; me: SelfInfo | null; canCall: boolean; sharing: boolean; onChange: () => void;
    /** Notifications for this chat are off. */
    muted: boolean; onToggleMute: () => void;
  } = $props();
  let choosing = $state(false);

  async function sharePeer() {
    error = "";
    choosing = true;
    try {
      await startShare(peer.id);
    } catch (e) {
      const msg = String(e);
      if (!msg.includes("canceled")) error = msg;
    } finally {
      choosing = false;
    }
  }

  async function callPeer() {
    error = "";
    try {
      await startCall(peer.id);
    } catch (e) {
      error = String(e);
    }
  }

  let messages = $state<Message[]>([]);
  let transfers = $state<Transfer[]>([]);
  let callLog = $state<CallLogEntry[]>([]);
  let dragging = $state(false);
  let hasMore = $state(false);
  let loading = $state(false);
  let text = $state("");
  let error = $state("");
  let showInfo = $state(false);
  let scroller: HTMLDivElement | undefined = $state();
  let input: HTMLTextAreaElement | undefined = $state();

  const PAGE = 100;

  function nearBottom() {
    if (!scroller) return true;
    return scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 80;
  }

  async function toBottom() {
    await tick();
    if (scroller) scroller.scrollTop = scroller.scrollHeight;
  }

  async function load(peerId: string) {
    loading = true;
    error = "";
    try {
      const [list, files, calls] = await Promise.all([getMessages(peerId), getTransfers(peerId), getCallLog({ peerId })]);
      if (peerId !== peer.id) return;
      messages = list;
      transfers = files;
      callLog = calls;
      hasMore = list.length >= PAGE;
      await toBottom();
      if (peer.unread > 0) {
        await markRead(peerId);
        onChange();
      }
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  async function loadOlder() {
    if (!messages.length || !scroller) return;
    const before = scroller.scrollHeight;
    const older = await getMessages(peer.id, messages[0].ts);
    hasMore = older.length >= PAGE;
    const ids = new Set(messages.map((m) => m.id));
    messages = [...older.filter((m) => !ids.has(m.id)), ...messages];
    await tick();
    scroller.scrollTop = scroller.scrollHeight - before;
  }

  // Reload whenever another peer is selected.
  let loadedFor = "";
  $effect(() => {
    const id = peer.id;
    if (id !== loadedFor) {
      loadedFor = id;
      messages = [];
      transfers = [];
      callLog = [];
      text = "";
      showInfo = false;
      load(id);
      input?.focus();
    }
  });

  async function send() {
    const t = text.trim();
    if (!t) return;
    error = "";
    try {
      const m = await sendMessage(peer.id, t);
      upsert(m);
      text = "";
      autosize();
      await toBottom();
    } catch (e) {
      error = String(e);
    }
  }

  function upsert(m: Message) {
    messages = mergeMessage(messages, m);
  }

  function upsertTransfer(t: Transfer) {
    transfers = mergeTransfer(transfers, t);
  }

  async function send_paths(paths: string[]) {
    if (!paths.length) return;
    error = "";
    try {
      (await sendFiles(peer.id, paths)).forEach(upsertTransfer);
      await toBottom();
    } catch (e) {
      error = String(e);
    }
  }

  async function pickFiles() {
    const picked = await open({ multiple: true, directory: false, title: `Send files to ${peer.name}` });
    if (picked) await send_paths(Array.isArray(picked) ? picked : [picked]);
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      send();
    }
  }

  function autosize() {
    if (!input) return;
    input.style.height = "auto";
    input.style.height = Math.min(input.scrollHeight, 160) + "px";
  }

  async function toggleVerified() {
    try {
      await setVerified(peer.id, !peer.verified);
      onChange();
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    const unlisten: (() => void)[] = [];
    onTransfer(async (t) => {
      if (t.peer_id !== peer.id || t.group_id) return;
      const isNew = !transfers.some((x) => x.id === t.id && x.outgoing === t.outgoing);
      const stick = nearBottom();
      upsertTransfer(t);
      if (isNew && stick) await toBottom();
    }).then((u) => unlisten.push(u));
    getCurrentWebview()
      .onDragDropEvent((e) => {
        const p = e.payload;
        if (p.type === "enter" || p.type === "over") dragging = true;
        else if (p.type === "leave") dragging = false;
        else if (p.type === "drop") {
          dragging = false;
          send_paths(p.paths);
        }
      })
      .then((u) => unlisten.push(u));
    onCallLog(async (e) => {
      if (e.group_id || e.peer_id !== peer.id) return;
      const stick = nearBottom();
      callLog = [...callLog, e];
      if (!e.read && document.hasFocus()) {
        await markRead(peer.id);
        onChange();
      }
      if (stick) await toBottom();
    }).then((u) => unlisten.push(u));
    onMessage(async (m) => {
      if (m.peer_id !== peer.id) return;
      const stick = nearBottom();
      upsert(m);
      if (!m.outgoing && document.hasFocus()) {
        await markRead(peer.id);
        onChange();
      }
      if (stick) await toBottom();
    }).then((u) => unlisten.push(u));
    return () => unlisten.forEach((u) => u());
  });

  type Item =
    | { kind: "m"; ts: number; key: string; m: Message }
    | { kind: "t"; ts: number; key: string; t: Transfer }
    | { kind: "c"; ts: number; key: string; c: CallLogEntry };
  // Messages and files in one timeline. Only files inside the loaded message window are shown.
  const items = $derived.by(() => {
    const from = hasMore && messages.length ? messages[0].ts : -Infinity;
    const list: Item[] = [
      ...messages.map((m) => ({ kind: "m" as const, ts: m.ts, key: `m${m.outgoing}${m.id}`, m })),
      ...transfers.filter((t) => t.ts >= from).map((t) => ({ kind: "t" as const, ts: t.ts, key: `t${t.outgoing}${t.id}`, t })),
      ...callLog.filter((c) => c.ts >= from).map((c, i) => ({ kind: "c" as const, ts: c.ts, key: `c${c.id}${i}`, c })),
    ];
    return list.sort((a, b) => a.ts - b.ts);
  });
  const showDay = (i: number) => i === 0 || day(items[i - 1].ts) !== day(items[i].ts);
  const pendingCount = $derived(
    messages.filter((m) => m.status === "pending").length + transfers.filter((t) => t.status === "pending").length,
  );
</script>

<section class="chat">
  <header>
    <Avatar id={peer.id} online={peer.online} presence={peer.presence} size={38} />
    <div class="who">
      <div class="name">
        {peer.name}
        {#if peer.verified}<span class="badge ok" title="You compared fingerprints">Verified</span>{/if}
      </div>
      <div class="status muted small" class:on={peer.online}>
        {peer.online ? presenceLabel(peer.presence, peer.activity) : `Offline · last seen ${seen(peer.last_seen_secs)}`}
        {#if peer.online && peer.status}· <span class="said">“{peer.status}”</span>{/if}
        {#if peer.version}
          {@const old = me ? olderVersion(peer.version, me.version) : false}
          · <span class:old title={old ? `They run an older version than yours (${me?.version}): they haven't updated yet` : "The HeziPeep version they run"}>v{peer.version}{old ? " (older)" : ""}</span>
        {/if}
      </div>
    </div>
    <button class="ghost call" disabled={!canCall} onclick={callPeer}
      title={!canCall ? "End or resume your call on hold first" : peer.online ? `Call ${peer.name}` : `${peer.name} looks offline; the call may not get through`}>
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"><path d="M22 16.9v3a2 2 0 0 1-2.2 2 19.8 19.8 0 0 1-8.6-3.1 19.5 19.5 0 0 1-6-6A19.8 19.8 0 0 1 2.1 4.2 2 2 0 0 1 4.1 2h3a2 2 0 0 1 2 1.7c.1.9.4 1.8.7 2.7a2 2 0 0 1-.5 2.1L8 9.8a16 16 0 0 0 6 6l1.3-1.3a2 2 0 0 1 2.1-.4c.9.3 1.8.6 2.7.7a2 2 0 0 1 1.7 2z" /></svg>
      Call
    </button>
    <button class="ghost call" disabled={!peer.online || sharing || choosing} onclick={sharePeer}
      title={!peer.online ? `${peer.name} is offline` : sharing ? "You're already sharing" : `Share your screen with ${peer.name}`}>
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"><rect x="2" y="3" width="20" height="14" rx="2" /><path d="M8 21h8M12 17v4" /></svg>
      {choosing ? "Choosing…" : "Share screen"}
    </button>
    <MuteButton {muted} onToggle={onToggleMute} />
    <button class="ghost" class:active={showInfo} onclick={() => (showInfo = !showInfo)}>Details</button>
  </header>

  {#if showInfo}
    <div class="info">
      <dl>
        <dt>Address</dt><dd class="mono">{peer.addr || "Not currently on the network"}</dd>
        <dt>System</dt><dd>{osLabel(peer.os)}</dd>
        <dt>Version</dt><dd>{peer.version ?? "Known while they're online"}</dd>
        {#if peer.via}<dt>Found by</dt><dd>{viaLabel[peer.via]}</dd>{/if}
        <dt>Device ID</dt><dd class="mono">{peer.id}</dd>
        <dt>Their fingerprint</dt>
        <dd class="mono">{peer.fingerprint ?? "Known after the first connection"}</dd>
        {#if me}<dt>Your fingerprint</dt><dd class="mono">{me.fingerprint}</dd>{/if}
      </dl>
      {#if peer.fingerprint}
        <p class="muted small">
          To be sure you are talking to the right computer, check that the fingerprint shown on <em>their</em>
          screen (under Settings) is the same as the one above, then mark it verified. All messages are encrypted either way.
        </p>
        <button class="ghost" onclick={toggleVerified}>{peer.verified ? "Remove verification" : "Mark as verified"}</button>
      {/if}
    </div>
  {/if}

  <div class="messages" bind:this={scroller}>
    {#if hasMore}
      <button class="link older" onclick={loadOlder}>Load older messages</button>
    {/if}
    {#if !loading && items.length === 0}
      <div class="empty muted">
        No messages yet. Say hello to {peer.name}, or drop a file here to send it.
      </div>
    {/if}
    {#each items as item, i (item.key)}
      {#if showDay(i)}<div class="day muted small">{day(item.ts)}</div>{/if}
      {#if item.kind === "c"}
        {@const c = item.c}
        <CallLogLine e={c} action={!c.outgoing && c.outcome === "missed" || c.outgoing && c.outcome !== "answered" ? "Call back" : null}
          onAction={callPeer} />
      {:else if item.kind === "t"}
        <FileCard t={item.t} peerName={peer.name} onError={(e) => (error = e)} />
      {:else}
      {@const m = item.m}
      <div class="row" class:out={m.outgoing}>
        <div class="bubble" class:pending={m.status === "pending"}>
          <div class="text">{m.text}</div>
          <div class="meta">
            {clock(m.ts)}
            {#if m.outgoing}
              <span title={m.status === "sent" ? "Delivered" : "Waiting to be delivered"}>
                {m.status === "sent" ? "✓" : "🕓"}
              </span>
            {/if}
          </div>
        </div>
      </div>
      {/if}
    {/each}
  </div>

  {#if dragging}
    <div class="drop" aria-hidden="true"><div>Drop to send to {peer.name}</div></div>
  {/if}

  {#if pendingCount > 0 && !peer.online}
    <div class="queued small">
      {pendingCount === 1 ? "1 item" : `${pendingCount} items`} will be delivered when {peer.name} is back online.
    </div>
  {/if}
  {#if error}<div class="error small">{error}</div>{/if}

  <form class="composer" onsubmit={(e) => { e.preventDefault(); send(); }}>
    <button type="button" class="attach" title="Send files" aria-label="Send files" onclick={pickFiles}>
      <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2">
        <path d="M21.4 11.1 12.2 20.3a6 6 0 0 1-8.5-8.5l9.2-9.2a4 4 0 0 1 5.7 5.7l-9.2 9.2a2 2 0 0 1-2.8-2.8l8.5-8.5" />
      </svg>
    </button>
    <textarea
      bind:this={input}
      bind:value={text}
      rows="1"
      placeholder={`Message ${peer.name}`}
      onkeydown={onKey}
      oninput={autosize}
    ></textarea>
    <button type="submit" class="primary" disabled={!text.trim()}>Send</button>
  </form>
</section>

<style>
  .chat { display: flex; flex-direction: column; height: 100%; min-height: 0; position: relative; }
  .drop {
    position: absolute; inset: 8px; border: 2px dashed var(--accent); border-radius: 14px;
    background: color-mix(in srgb, var(--accent) 10%, var(--bg)); display: grid; place-items: center;
    font-weight: 600; color: var(--accent); pointer-events: none;
  }
  .call { display: flex; align-items: center; gap: 6px; }
  .call:disabled { opacity: 0.5; }
  .attach { border: 0; background: none; color: var(--muted); padding: 8px; border-radius: 8px; display: grid; }
  .attach:hover { background: var(--accent-soft); color: var(--accent); }
  header { display: flex; align-items: center; gap: 12px; padding: 12px 20px; border-bottom: 1px solid var(--line); background: var(--panel); }
  .who { flex: 1; min-width: 0; }
  .name { font-weight: 600; font-size: 15px; display: flex; align-items: center; gap: 8px; }
  .said { font-style: italic; }
  .status.on { color: var(--ok); }
  .badge { font-size: 11px; font-weight: 600; padding: 1px 7px; border-radius: 999px; }
  .badge.ok { background: color-mix(in srgb, var(--ok) 15%, transparent); color: var(--ok); }
  .old { color: #c77d00; font-weight: 600; }

  .info { padding: 14px 20px; border-bottom: 1px solid var(--line); background: var(--panel); }
  .info dl { margin: 0 0 10px; }
  .info p { margin: 0 0 10px; max-width: 560px; }

  .messages { flex: 1; overflow-y: auto; padding: 16px 20px; display: flex; flex-direction: column; gap: 4px; }
  .empty { margin: auto; }
  .older { align-self: center; margin-bottom: 8px; }
  .day { align-self: center; margin: 12px 0 6px; }
  .row { display: flex; }
  .row.out { justify-content: flex-end; }
  .bubble {
    max-width: min(70%, 560px); padding: 7px 11px 5px; border-radius: 14px;
    background: var(--panel); border: 1px solid var(--line);
  }
  .row.out .bubble { background: var(--accent); color: #fff; border-color: var(--accent); }
  .bubble.pending { opacity: 0.7; }
  .text { white-space: pre-wrap; overflow-wrap: anywhere; line-height: 1.4; }
  .meta { font-size: 11px; opacity: 0.7; text-align: right; margin-top: 2px; display: flex; gap: 4px; justify-content: flex-end; }

  .queued { padding: 6px 20px; color: var(--muted); background: var(--panel); border-top: 1px solid var(--line); }
  .error { padding: 6px 20px; color: var(--err); }

  .composer { display: flex; gap: 8px; align-items: flex-end; padding: 12px 20px; border-top: 1px solid var(--line); background: var(--panel); }
  .composer textarea { flex: 1; resize: none; font-family: inherit; font-size: 14px; max-height: 160px; line-height: 1.4; }
  .primary:disabled { opacity: 0.5; }
</style>
