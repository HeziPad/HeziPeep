<script lang="ts">
  import { errorText, t, tn } from "$lib/i18n/index.svelte";
  import Avatar from "$lib/Avatar.svelte";
  import MuteButton from "$lib/MuteButton.svelte";
  import MessageBubble from "$lib/MessageBubble.svelte";
  import Composer from "$lib/Composer.svelte";
  import ChatSearch from "$lib/ChatSearch.svelte";
  import { onMount, tick } from "svelte";
  import { ask, open } from "@tauri-apps/plugin-dialog";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import FileCard from "$lib/FileCard.svelte";
  import CallLogLine from "$lib/CallLogLine.svelte";
  import { playSound } from "$lib/sounds";
  import { peep, presenceLabel, deleteMessage, editMessage, onChatRead, onTyping, react, searchMessages, shownText,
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
      if (!msg.includes("canceled")) error = errorText(msg);
    } finally {
      choosing = false;
    }
  }

  async function callPeer() {
    error = "";
    try {
      await startCall(peer.id);
    } catch (e) {
      error = errorText(e);
    }
  }

  let messages = $state<Message[]>([]);
  let transfers = $state<Transfer[]>([]);
  let callLog = $state<CallLogEntry[]>([]);
  let dragging = $state(false);
  let hasMore = $state(false);
  let loading = $state(false);
  let error = $state("");
  let showInfo = $state(false);
  let showSearch = $state(false);
  let scroller: HTMLDivElement | undefined = $state();
  let composer: Composer | undefined = $state();
  let reply = $state<{ id: string; name: string; text: string } | null>(null);
  let editing = $state<{ id: string; text: string } | null>(null);
  /** They're typing until this time. */
  let typingUntil = $state(0);
  let now = $state(Date.now());
  /** A message briefly highlighted after jumping to it. */
  let flashId = $state("");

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
      error = errorText(e);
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
      reply = null;
      editing = null;
      typingUntil = 0;
      showInfo = false;
      showSearch = false;
      load(id);
      composer?.focus();
    }
  });

  async function send(text: string) {
    error = "";
    const m = await sendMessage(peer.id, text, reply?.id ?? null);
    upsert(m);
    playSound("sent");
    await toBottom();
  }

  let peeping = $state(false);
  async function sendPeep() {
    error = "";
    peeping = true;
    setTimeout(() => (peeping = false), 600);
    try {
      await peep(peer.id);
      playSound("peep");
    } catch (e) {
      error = errorText(e);
    }
  }

  const nameFor = (m: Message) => (m.outgoing ? t("chat.you") : peer.name);

  function startReply(m: Message) {
    editing = null;
    reply = { id: m.id, name: nameFor(m), text: shownText(m) };
  }

  function startEdit(m: Message) {
    reply = null;
    editing = { id: m.id, text: shownText(m) };
  }

  function editLast() {
    const m = [...messages].reverse().find((x) => x.outgoing && !x.deleted);
    if (m) startEdit(m);
  }

  async function remove(m: Message) {
    const ok = await ask(t("chat.deleteQ"), { title: t("chat.deleteMsg"), kind: "warning", okLabel: t("chat.delete"), cancelLabel: t("common.cancel") });
    if (!ok) return;
    try {
      await deleteMessage({ peerId: peer.id }, m.id);
    } catch (e) {
      error = errorText(e);
    }
  }

  async function reactTo(m: Message, emoji: string, on: boolean) {
    try {
      await react({ peerId: peer.id }, m.id, emoji, on);
    } catch (e) {
      error = errorText(e);
    }
  }

  /** Scroll to a message, loading older pages if needed, and highlight it. */
  async function jump(id: string) {
    for (let i = 0; i < 20 && !messages.some((m) => m.id === id) && hasMore; i++) await loadOlder();
    await tick();
    const el = document.getElementById(`msg-${id}`);
    if (!el) {
      error = t("chat.gone");
      return;
    }
    el.scrollIntoView({ block: "center", behavior: "smooth" });
    flashId = id;
    setTimeout(() => flashId === id && (flashId = ""), 1600);
  }

  function upsert(m: Message) {
    messages = mergeMessage(messages, m);
  }

  function upsertTransfer(tr: Transfer) {
    transfers = mergeTransfer(transfers, tr);
  }

  async function send_paths(paths: string[]) {
    if (!paths.length) return;
    error = "";
    try {
      (await sendFiles(peer.id, paths)).forEach(upsertTransfer);
      await toBottom();
    } catch (e) {
      error = errorText(e);
    }
  }

  async function pickFiles() {
    const picked = await open({ multiple: true, directory: false, title: t("chat.sendFilesTo", { name: peer.name }) });
    if (picked) await send_paths(Array.isArray(picked) ? picked : [picked]);
  }


  async function toggleVerified() {
    try {
      await setVerified(peer.id, !peer.verified);
      onChange();
    } catch (e) {
      error = errorText(e);
    }
  }

  onMount(() => {
    const unlisten: (() => void)[] = [];
    onTransfer(async (tr) => {
      if (tr.peer_id !== peer.id || tr.group_id) return;
      const isNew = !transfers.some((x) => x.id === tr.id && x.outgoing === tr.outgoing);
      const stick = nearBottom();
      upsertTransfer(tr);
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
    onChatRead((e) => {
      if (e.peer_id !== peer.id) return;
      messages = messages.map((m) => (m.outgoing && m.status === "sent" && m.ts <= e.ts ? { ...m, status: "read" } : m));
    }).then((u) => unlisten.push(u));
    onTyping((e) => {
      if (e.peer_id === peer.id && !e.group_id) typingUntil = Date.now() + 5000;
    }).then((u) => unlisten.push(u));
    const clockTimer = setInterval(() => (now = Date.now()), 1000);
    unlisten.push(() => clearInterval(clockTimer));
    onMessage(async (m) => {
      if (m.peer_id !== peer.id) return;
      const stick = nearBottom();
      if (!m.outgoing && !messages.some((x) => x.id === m.id)) typingUntil = 0;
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
      ...transfers.filter((x) => x.ts >= from).map((x) => ({ kind: "t" as const, ts: x.ts, key: `t${x.outgoing}${x.id}`, t: x })),
      ...callLog.filter((c) => c.ts >= from).map((c, i) => ({ kind: "c" as const, ts: c.ts, key: `c${c.id}${i}`, c })),
    ];
    return list.sort((a, b) => a.ts - b.ts);
  });
  const showDay = (i: number) => i === 0 || day(items[i - 1].ts) !== day(items[i].ts);
  const pendingCount = $derived(
    messages.filter((m) => m.status === "pending").length + transfers.filter((x) => x.status === "pending").length,
  );
</script>

<svelte:window onkeydown={(e) => { if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f") { e.preventDefault(); showSearch = true; } }} />

<section class="chat">
  <header class="fixbar">
    <Avatar id={peer.id} online={peer.online} presence={peer.presence} size={38} />
    <div class="who grow">
      <div class="name">
        <bdi>{peer.name}</bdi>
        {#if peer.verified}<span class="badge ok" title={t("chat.verifiedTitle")}>{t("chat.verified")}</span>{/if}
      </div>
      <div class="status muted small" class:on={peer.online}>
        {peer.online ? presenceLabel(peer.presence, peer.activity) : t("chat.offlineSeen", { ago: seen(peer.last_seen_secs) })}
        {#if peer.online && peer.status}· <span class="said">“<bdi>{peer.status}</bdi>”</span>{/if}
        {#if peer.version}
          {@const old = me ? olderVersion(peer.version, me.version) : false}
          · <span class:old title={old ? t("chat.olderVersion", { v: me?.version ?? "" }) : t("chat.theirVersion")}>v{peer.version}{old ? ` ${t("chat.older")}` : ""}</span>
        {/if}
      </div>
    </div>
    <button class="ghost call" disabled={!canCall} onclick={callPeer}
      title={!canCall ? t("chat.endHeldFirst") : peer.online ? t("chat.callTitle", { name: peer.name }) : t("chat.offlineCall", { name: peer.name })}>
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"><path d="M22 16.9v3a2 2 0 0 1-2.2 2 19.8 19.8 0 0 1-8.6-3.1 19.5 19.5 0 0 1-6-6A19.8 19.8 0 0 1 2.1 4.2 2 2 0 0 1 4.1 2h3a2 2 0 0 1 2 1.7c.1.9.4 1.8.7 2.7a2 2 0 0 1-.5 2.1L8 9.8a16 16 0 0 0 6 6l1.3-1.3a2 2 0 0 1 2.1-.4c.9.3 1.8.6 2.7.7a2 2 0 0 1 1.7 2z" /></svg>
      {t("chat.call")}
    </button>
    <button class="ghost call" disabled={!peer.online || sharing || choosing} onclick={sharePeer}
      title={!peer.online ? t("chat.isOffline", { name: peer.name }) : sharing ? t("chat.alreadySharing") : t("chat.shareTitle", { name: peer.name })}>
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"><rect x="2" y="3" width="20" height="14" rx="2" /><path d="M8 21h8M12 17v4" /></svg>
      {choosing ? t("chat.choosing") : t("chat.shareScreen")}
    </button>
    <button class="ghost icon-btn peep-btn" class:bounce={peeping} disabled={!peer.online} onclick={sendPeep}
      title={peer.online ? t("chat.peepTitle", { name: peer.name }) : t("chat.isOffline", { name: peer.name })} aria-label={t("chat.peep")}>🐥</button>
    <button class="ghost icon-btn" class:active={showSearch} onclick={() => (showSearch = !showSearch)} title={t("chat.search")} aria-label={t("chat.searchLabel")}>
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7" /><path d="M21 21l-4.3-4.3" /></svg>
    </button>
    <MuteButton {muted} onToggle={onToggleMute} />
    <button class="ghost" class:active={showInfo} onclick={() => (showInfo = !showInfo)}>{t("chat.details")}</button>
  </header>

  {#if showSearch}
    <ChatSearch search={async (q) => (await searchMessages(peer.id, q)).map((m) => ({ id: m.id, ts: m.ts, who: nameFor(m), text: shownText(m) }))}
      onPick={(id) => jump(id)} onClose={() => (showSearch = false)} />
  {/if}

  {#if showInfo}
    <div class="info">
      <dl>
        <dt>{t("chat.address")}</dt><dd class="mono" dir="ltr">{peer.addr || t("chat.notOnNetwork")}</dd>
        <dt>{t("chat.system")}</dt><dd>{osLabel(peer.os)}</dd>
        <dt>{t("chat.version")}</dt><dd>{peer.version ?? t("chat.knownOnline")}</dd>
        {#if peer.via}<dt>{t("chat.foundBy")}</dt><dd>{viaLabel(peer.via)}</dd>{/if}
        <dt>{t("chat.deviceId")}</dt><dd class="mono" dir="ltr">{peer.id}</dd>
        <dt>{t("chat.theirFp")}</dt>
        <dd class="mono" dir="ltr">{peer.fingerprint ?? t("chat.knownAfter")}</dd>
        {#if me}<dt>{t("chat.yourFp")}</dt><dd class="mono" dir="ltr">{me.fingerprint}</dd>{/if}
      </dl>
      {#if peer.fingerprint}
        <p class="muted small">{t("chat.verifyNote")}</p>
        <button class="ghost" onclick={toggleVerified}>{peer.verified ? t("chat.unverify") : t("chat.verify")}</button>
      {/if}
    </div>
  {/if}

  <div class="messages" bind:this={scroller}>
    {#if hasMore}
      <button class="link older" onclick={loadOlder}>{t("chat.loadOlder")}</button>
    {/if}
    {#if !loading && items.length === 0}
      <div class="empty muted">
        {t("chat.empty", { name: peer.name })}
      </div>
    {/if}
    {#each items as item, i (item.key)}
      {#if showDay(i)}<div class="day muted small">{day(item.ts)}</div>{/if}
      {#if item.kind === "c"}
        {@const c = item.c}
        <CallLogLine e={c} name={peer.name} action={c.outcome !== "peep" && (!c.outgoing && c.outcome === "missed" || c.outgoing && c.outcome !== "answered") ? t("chat.callBack") : null}
          onAction={callPeer} />
      {:else if item.kind === "t"}
        <FileCard t={item.t} peerName={peer.name} onError={(e) => (error = e)} />
      {:else}
      {@const m = item.m}
      {@const r = m.reply_to ? messages.find((x) => x.id === m.reply_to) : null}
      <MessageBubble id={m.id} outgoing={m.outgoing} text={shownText(m)} deleted={m.deleted} edited={m.edited_text !== null}
        reactions={m.reactions} pending={m.status === "pending"} flash={flashId === m.id}
        reply={m.reply_to ? { id: m.reply_to, name: r ? nameFor(r) : "", text: r ? (r.deleted ? t("chat.deletedMsg") : shownText(r)) : "" } : null}
        nameOf={(id) => (id === peer.id ? peer.name : t("chat.you"))} onReply={() => startReply(m)} onReact={(e, on) => reactTo(m, e, on)}
        onEdit={m.outgoing ? () => startEdit(m) : undefined} onDelete={m.outgoing ? () => remove(m) : undefined} onJump={jump}>
        {#snippet meta()}
          {clock(m.ts)}
          {#if m.outgoing}
            <span class="tick" class:read={m.status === "read"}
              title={m.status === "read" ? t("chat.read") : m.status === "sent" ? t("chat.delivered") : t("chat.waitingDelivery")}>
              {m.status === "read" ? "✓✓" : m.status === "sent" ? "✓" : "🕓"}
            </span>
          {/if}
        {/snippet}
      </MessageBubble>
      {/if}
    {/each}
  </div>

  {#if dragging}
    <div class="drop" aria-hidden="true"><div>{t("chat.dropTo", { name: peer.name })}</div></div>
  {/if}

  {#if pendingCount > 0 && !peer.online}
    <div class="queued small">
      {tn("chat.queued", pendingCount, { name: peer.name })}
    </div>
  {/if}
  {#if error}<div class="error small">{error}</div>{/if}

  {#if typingUntil > now}
    <div class="typing small muted"><span class="dots"><i></i><i></i><i></i></span>{t("chat.typing", { name: peer.name })}</div>
  {/if}
  <Composer bind:this={composer} scope={{ peerId: peer.id }} placeholder={t("chat.messageTo", { name: peer.name })} bind:reply bind:editing
    onSend={send} onSaveEdit={(id, text) => editMessage({ peerId: peer.id }, id, text)} onFiles={send_paths} onPickFiles={pickFiles}
    onEditLast={editLast} onError={(e) => (error = e)} />
</section>

<style>
  .chat { display: flex; flex-direction: column; height: 100%; min-height: 0; position: relative; }
  .drop {
    position: absolute; inset: 8px; border: 2px dashed var(--accent); border-radius: 14px;
    background: color-mix(in srgb, var(--accent) 10%, var(--bg)); display: grid; place-items: center;
    font-weight: 600; color: var(--accent-strong); pointer-events: none;
  }
  .call { display: flex; align-items: center; gap: 6px; }
  .call:disabled { opacity: 0.5; }
  header {
    display: flex; align-items: center; gap: 12px; padding: 12px 20px; background: var(--panel);
    box-shadow: var(--shadow-1); position: relative; z-index: 2;
  }
  .who { flex: 1; min-width: 0; }
  .name { font-weight: 600; font-size: 15px; display: flex; align-items: center; gap: 8px; }
  .said { font-style: italic; }
  .status.on { color: var(--ok); }
  .badge { font-size: 11px; font-weight: 600; padding: 1px 7px; border-radius: 999px; }
  .badge.ok { background: color-mix(in srgb, var(--ok) 15%, transparent); color: var(--ok); }
  .old { color: #c77d00; font-weight: 600; }

  .info { padding: 14px 20px; border-top: 1px solid var(--line); background: var(--panel); box-shadow: var(--shadow-1); position: relative; z-index: 1; }
  .info dl { margin: 0 0 10px; }
  .info p { margin: 0 0 10px; max-width: 560px; }

  .messages { flex: 1; overflow-y: auto; padding: 16px 20px; display: flex; flex-direction: column; gap: 6px; }
  :global(:root[data-pattern="on"]) .messages { background-image: var(--pattern); background-attachment: local; }
  .tick { letter-spacing: -2px; }
  .peep-btn { font-size: 16px; line-height: 1; padding: 4px 8px; }
  .peep-btn.bounce { animation: hop 0.5s; }
  @keyframes hop { 30% { transform: translateY(-5px) rotate(-12deg); } 60% { transform: translateY(0) rotate(8deg); } }
  @media (prefers-reduced-motion: reduce) { .peep-btn.bounce { animation: none; } }
  .tick.read { font-weight: 800; }
  .icon-btn { display: grid; place-items: center; padding: 6px 9px; }
  .typing { padding: 4px 20px; display: flex; align-items: center; gap: 8px; }
  .dots { display: inline-flex; gap: 3px; }
  .dots i { width: 5px; height: 5px; border-radius: 50%; background: var(--muted); animation: blink 1.2s infinite; }
  .dots i:nth-child(2) { animation-delay: 0.2s; }
  .dots i:nth-child(3) { animation-delay: 0.4s; }
  @keyframes blink { 0%, 60%, 100% { opacity: 0.25; } 30% { opacity: 1; } }
  @media (prefers-reduced-motion: reduce) { .dots i { animation: none; } }
  .empty { margin: auto; }
  .older { align-self: center; margin-bottom: 8px; }
  .day { align-self: center; margin: 12px 0 6px; padding: 2px 12px; border-radius: 999px; background: var(--panel); box-shadow: var(--shadow-1); font-weight: 700; }

  .queued { padding: 6px 20px; color: var(--muted); background: var(--panel); border-top: 1px solid var(--line); }
  .error { padding: 6px 20px; color: var(--err); }

</style>
