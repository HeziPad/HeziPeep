<script lang="ts">
  import { onMount, tick } from "svelte";
  import {
    clock, day, getMessages, markRead, onMessage, osLabel, seen, sendMessage, setVerified, viaLabel,
    type Message, type Peer, type SelfInfo,
  } from "$lib/api";

  let { peer, me, onChange }: { peer: Peer; me: SelfInfo | null; onChange: () => void } = $props();

  let messages = $state<Message[]>([]);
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
      const list = await getMessages(peerId);
      if (peerId !== peer.id) return;
      messages = list;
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
    const i = messages.findIndex((x) => x.id === m.id && x.outgoing === m.outgoing);
    if (i >= 0) messages[i] = m;
    else messages = [...messages, m];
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
    let unlisten: (() => void) | undefined;
    onMessage(async (m) => {
      if (m.peer_id !== peer.id) return;
      const stick = nearBottom();
      upsert(m);
      if (!m.outgoing && document.hasFocus()) {
        await markRead(peer.id);
        onChange();
      }
      if (stick) await toBottom();
    }).then((u) => (unlisten = u));
    return () => unlisten?.();
  });

  const showDay = (i: number) => i === 0 || day(messages[i - 1].ts) !== day(messages[i].ts);
  const pendingCount = $derived(messages.filter((m) => m.status === "pending").length);
</script>

<section class="chat">
  <header>
    <div class="avatar">{peer.name.slice(0, 1).toUpperCase()}<span class="dot" class:on={peer.online}></span></div>
    <div class="who">
      <div class="name">
        {peer.name}
        {#if peer.verified}<span class="badge ok" title="You compared fingerprints">Verified</span>{/if}
      </div>
      <div class="status muted small" class:on={peer.online}>
        {peer.online ? "Online" : `Offline · last seen ${seen(peer.last_seen_secs)}`}
      </div>
    </div>
    <button class="ghost" class:active={showInfo} onclick={() => (showInfo = !showInfo)}>Details</button>
  </header>

  {#if showInfo}
    <div class="info">
      <dl>
        <dt>Address</dt><dd class="mono">{peer.addr || "Not currently on the network"}</dd>
        <dt>System</dt><dd>{osLabel(peer.os)}</dd>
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
    {#if !loading && messages.length === 0}
      <div class="empty muted">
        No messages yet. Say hello to {peer.name}.
      </div>
    {/if}
    {#each messages as m, i (m.outgoing + m.id)}
      {#if showDay(i)}<div class="day muted small">{day(m.ts)}</div>{/if}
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
    {/each}
  </div>

  {#if pendingCount > 0 && !peer.online}
    <div class="queued small">
      {pendingCount === 1 ? "1 message" : `${pendingCount} messages`} will be delivered when {peer.name} is back online.
    </div>
  {/if}
  {#if error}<div class="error small">{error}</div>{/if}

  <form class="composer" onsubmit={(e) => { e.preventDefault(); send(); }}>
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
  .chat { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  header { display: flex; align-items: center; gap: 12px; padding: 12px 20px; border-bottom: 1px solid var(--line); background: var(--panel); }
  .who { flex: 1; min-width: 0; }
  .name { font-weight: 600; font-size: 15px; display: flex; align-items: center; gap: 8px; }
  .status.on { color: var(--ok); }
  .badge { font-size: 11px; font-weight: 600; padding: 1px 7px; border-radius: 999px; }
  .badge.ok { background: color-mix(in srgb, var(--ok) 15%, transparent); color: var(--ok); }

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
