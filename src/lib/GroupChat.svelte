<script lang="ts">
  import Avatar from "$lib/Avatar.svelte";
  import MuteButton from "$lib/MuteButton.svelte";
  import { onMount, tick } from "svelte";
  import { ask, open } from "@tauri-apps/plugin-dialog";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import FileCard from "$lib/FileCard.svelte";
  import CallLogLine from "$lib/CallLogLine.svelte";
  import {
    olderVersion, getCallLog, onCallLog, type CallLogEntry, getMessageWaiting, removeGroupMember, seen, cancelTransfer, joinGroupCall, startGroupShare, type CallView, type GroupCall, clock, day, getGroupMessages, getGroupTransfers, leaveGroup, markGroupRead, mergeGroupMessage,
    mergeTransfer, onGroupMessage, onTransfer, renameGroup, sendGroupFiles, sendGroupMessage, size, type Group,
    type GroupMessage, type Peer, type SelfInfo, type Transfer,
  } from "$lib/api";

  let { group, peers, me, call, held, groupCall, sharing, onAddPeople, onChange, muted, onToggleMute }: {
    group: Group; peers: Peer[]; me: SelfInfo | null; sharing: boolean;
    /** The call I'm talking in and the one on hold (any), and the call going on in this group that I'm not in. */
    call: CallView | null; held: CallView | null; groupCall: GroupCall | null;
    onAddPeople: () => void; onChange: () => void;
    /** Notifications for this group are off. */
    muted: boolean; onToggleMute: () => void;
  } = $props();
  let joining = $state(false);
  const inThisCall = $derived(call?.group_id === group.id);
  const heldHere = $derived(held?.group_id === group.id);
  /** Joining puts my current call on hold, which needs a free hold slot. */
  const blocked = $derived(call !== null && held !== null && !heldHere);

  let choosing = $state(false);

  async function present() {
    error = "";
    choosing = true;
    try {
      await startGroupShare(group.id);
    } catch (e) {
      const msg = String(e);
      if (!msg.includes("canceled")) error = msg;
    } finally {
      choosing = false;
    }
  }

  async function joinCall() {
    error = "";
    joining = true;
    try {
      await joinGroupCall(group.id);
    } catch (e) {
      error = String(e);
    } finally {
      joining = false;
    }
  }

  let messages = $state<GroupMessage[]>([]);
  let transfers = $state<Transfer[]>([]);
  let callLog = $state<CallLogEntry[]>([]);
  let dragging = $state(false);
  let hasMore = $state(false);
  let loading = $state(false);
  let text = $state("");
  let error = $state("");
  let showInfo = $state(false);
  let newName = $state("");
  let scroller: HTMLDivElement | undefined = $state();
  let input: HTMLTextAreaElement | undefined = $state();

  const PAGE = 100;

  const peerOf = (id: string) => peers.find((p) => p.id === id);
  /** Live name if we can see them, else the name the group knows. */
  const nameOf = (id: string) =>
    id === me?.id ? "You" : peerOf(id)?.name ?? group.members.find((m) => m.id === id)?.name ?? "Someone";
  const others = $derived(group.members.filter((m) => m.id !== me?.id));
  const onlineCount = $derived(others.filter((m) => peerOf(m.id)?.online).length);

  function nearBottom() {
    if (!scroller) return true;
    return scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 80;
  }

  async function toBottom() {
    await tick();
    if (scroller) scroller.scrollTop = scroller.scrollHeight;
  }

  async function load(groupId: string) {
    loading = true;
    error = "";
    try {
      const [list, files, calls] = await Promise.all([getGroupMessages(groupId), getGroupTransfers(groupId), getCallLog({ groupId })]);
      if (groupId !== group.id) return;
      messages = list;
      transfers = files;
      callLog = calls;
      hasMore = list.length >= PAGE;
      await toBottom();
      if (group.unread > 0) {
        await markGroupRead(groupId);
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
    const older = await getGroupMessages(group.id, messages[0].ts);
    hasMore = older.length >= PAGE;
    const ids = new Set(messages.map((m) => m.id));
    messages = [...older.filter((m) => !ids.has(m.id)), ...messages];
    await tick();
    scroller.scrollTop = scroller.scrollHeight - before;
  }

  let loadedFor = "";
  $effect(() => {
    const id = group.id;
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
      messages = mergeGroupMessage(messages, await sendGroupMessage(group.id, t));
      text = "";
      autosize();
      await toBottom();
    } catch (e) {
      error = String(e);
    }
  }

  async function sendPaths(paths: string[]) {
    if (!paths.length || !group.joined) return;
    error = "";
    try {
      (await sendGroupFiles(group.id, paths)).forEach((t) => (transfers = mergeTransfer(transfers, t)));
      await toBottom();
    } catch (e) {
      error = String(e);
    }
  }

  async function pickFiles() {
    const picked = await open({ multiple: true, directory: false, title: `Send files to ${group.name}` });
    if (picked) await sendPaths(Array.isArray(picked) ? picked : [picked]);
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

  async function rename() {
    error = "";
    try {
      await renameGroup(group.id, newName);
      onChange();
    } catch (e) {
      error = String(e);
    }
  }

  /** "Online", or when we last saw them (an old identity is never seen again). */
  function presence(id: string): string {
    const p = peerOf(id);
    if (p?.online) return "Online";
    if (!p) return "Never seen on this network";
    return `Offline · last seen ${seen(p.last_seen_secs)}`;
  }

  async function remove(id: string) {
    const ok = await ask(
      `Remove ${nameOf(id)} from ${group.name}? They stop getting its messages. Someone in the group can add them again later.`,
      { title: "Remove from group", kind: "warning" },
    );
    if (!ok) return;
    error = "";
    try {
      await removeGroupMember(group.id, id);
      waiting = null;
      onChange();
    } catch (e) {
      error = String(e);
    }
  }

  /** The message whose "waiting for" list is open, and who it's waiting for. */
  let waiting = $state<{ id: string; peers: string[] } | null>(null);
  async function showWaiting(m: GroupMessage) {
    if (waiting?.id === m.id) {
      waiting = null;
      return;
    }
    try {
      waiting = { id: m.id, peers: await getMessageWaiting(group.id, m.id) };
    } catch (e) {
      error = String(e);
    }
  }

  async function leave() {
    const ok = await ask(`Leave ${group.name}? You'll stop getting its messages.`, { title: "Leave group", kind: "warning" });
    if (!ok) return;
    error = "";
    try {
      await leaveGroup(group.id);
      onChange();
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    const unlisten: (() => void)[] = [];
    onGroupMessage(async (m) => {
      if (m.group_id !== group.id) return;
      const stick = nearBottom();
      messages = mergeGroupMessage(messages, m);
      if (!m.outgoing && document.hasFocus()) {
        await markGroupRead(group.id);
        onChange();
      }
      if (stick) await toBottom();
    }).then((u) => unlisten.push(u));
    onCallLog(async (e) => {
      if (e.group_id !== group.id) return;
      const stick = nearBottom();
      callLog = [...callLog, e];
      if (!e.read && document.hasFocus()) {
        await markGroupRead(group.id);
        onChange();
      }
      if (stick) await toBottom();
    }).then((u) => unlisten.push(u));
    onTransfer(async (t) => {
      if (t.group_id !== group.id) return;
      const isNew = !transfers.some((x) => x.id === t.id && x.outgoing === t.outgoing);
      const stick = nearBottom();
      transfers = mergeTransfer(transfers, t);
      if (isNew && stick) await toBottom();
    }).then((u) => unlisten.push(u));
    getCurrentWebview()
      .onDragDropEvent((e) => {
        const p = e.payload;
        if (p.type === "enter" || p.type === "over") dragging = group.joined;
        else if (p.type === "leave") dragging = false;
        else if (p.type === "drop") {
          dragging = false;
          sendPaths(p.paths);
        }
      })
      .then((u) => unlisten.push(u));
    return () => unlisten.forEach((u) => u());
  });

  /** A file we sent to the group: one entry per member, shown as one card. */
  type Sent = { t: Transfer; rows: Transfer[]; text: string };

  function summarize(rows: Transfer[]): Sent {
    const count = (...st: string[]) => rows.filter((r) => st.includes(r.status)).length;
    const [done, active, offered, pending] = [count("done"), count("transferring"), count("offered"), count("pending")];
    const status: Transfer["status"] = active ? "transferring" : offered ? "offered" : pending ? "pending" : done ? "done" : rows[0].status;
    const rate = rows.reduce((n, r) => n + r.rate, 0);
    const n = rows.length;
    const parts = [`Sent to ${done} of ${n}`];
    if (active) parts.push(`${active} downloading${rate ? ` · ${size(rate)}/s` : ""}`);
    if (offered) parts.push(`${offered} haven't accepted`);
    if (pending) parts.push(`${pending} offline`);
    const refused = count("declined", "canceled", "failed");
    if (refused) parts.push(`${refused} didn't take it`);
    const t: Transfer = { ...rows[0], status, rate, bytes: Math.floor(rows.reduce((s, r) => s + r.bytes, 0) / n) };
    return { t, rows, text: done === n ? `Sent to everyone (${n})` : parts.join(" · ") };
  }

  async function cancelAll(rows: Transfer[]) {
    for (const r of rows) {
      if (["pending", "offered", "transferring"].includes(r.status)) await cancelTransfer(r.peer_id, r.id);
    }
  }

  type Item =
    | { kind: "m"; ts: number; key: string; m: GroupMessage }
    | { kind: "in"; ts: number; key: string; t: Transfer }
    | { kind: "out"; ts: number; key: string; s: Sent }
    | { kind: "c"; ts: number; key: string; c: CallLogEntry };
  // Messages and files in one timeline. Only files inside the loaded message window are shown.
  const items = $derived.by(() => {
    const from = hasMore && messages.length ? messages[0].ts : -Infinity;
    const shown = transfers.filter((t) => t.ts >= from);
    const sent = new Map<string, Transfer[]>();
    for (const t of shown.filter((t) => t.outgoing)) sent.set(t.id, [...(sent.get(t.id) ?? []), t]);
    const list: Item[] = [
      ...messages.map((m) => ({ kind: "m" as const, ts: m.ts, key: `m${m.id}`, m })),
      ...shown.filter((t) => !t.outgoing).map((t) => ({ kind: "in" as const, ts: t.ts, key: `i${t.peer_id}${t.id}`, t })),
      ...[...sent.values()].map((rows) => ({ kind: "out" as const, ts: rows[0].ts, key: `o${rows[0].id}`, s: summarize(rows) })),
      ...callLog.filter((c) => c.ts >= from).map((c, i) => ({ kind: "c" as const, ts: c.ts, key: `c${c.id}${i}`, c })),
    ];
    return list.sort((a, b) => a.ts - b.ts);
  });
  const showDay = (i: number) => i === 0 || day(items[i - 1].ts) !== day(items[i].ts);
  /** Show the sender's name on the first of a run of their messages. */
  const showSender = (i: number) => {
    const it = items[i];
    if (it.kind !== "m" || it.m.outgoing) return false;
    const prev = items[i - 1];
    return i === 0 || prev.kind !== "m" || prev.m.sender !== it.m.sender || showDay(i);
  };

  function delivery(m: GroupMessage): { mark: string; title: string } {
    const got = m.recipients - m.pending;
    if (m.recipients === 0 || m.pending === 0) return { mark: "✓", title: "Delivered to everyone" };
    if (got === 0) return { mark: "🕓", title: "Waiting to be delivered" };
    return { mark: `✓ ${got}/${m.recipients}`, title: `Delivered to ${got} of ${m.recipients}` };
  }
</script>

<section class="chat">
  <header>
    <Avatar id={group.id} group size={38} />
    <div class="who">
      <div class="name">{group.name}</div>
      <div class="muted small members">
        {#if group.joined}
          {others.map((m) => nameOf(m.id)).join(", ") || "Only you"} · {onlineCount} online
        {:else}
          You left this group
        {/if}
      </div>
    </div>
    {#if group.joined}
      <button class="ghost call" disabled={joining || inThisCall || blocked} onclick={joinCall}
        title={inThisCall ? "You're in this call" : heldHere ? "Take this call off hold" : blocked ? "End or resume your call on hold first"
          : call ? "Put your current call on hold and join" : groupCall ? "Join the call" : "Start a call with the group"}>
        <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"><path d="M22 16.9v3a2 2 0 0 1-2.2 2 19.8 19.8 0 0 1-8.6-3.1 19.5 19.5 0 0 1-6-6A19.8 19.8 0 0 1 2.1 4.2 2 2 0 0 1 4.1 2h3a2 2 0 0 1 2 1.7c.1.9.4 1.8.7 2.7a2 2 0 0 1-.5 2.1L8 9.8a16 16 0 0 0 6 6l1.3-1.3a2 2 0 0 1 2.1-.4c.9.3 1.8.6 2.7.7a2 2 0 0 1 1.7 2z" /></svg>
        {joining ? "Joining…" : heldHere ? "Resume call" : groupCall ? "Join call" : "Call"}
      </button>
      <button class="ghost call" disabled={sharing || choosing} onclick={present}
        title={sharing ? "You're already sharing" : "Share your screen with everyone in the group (takes over from whoever is presenting)"}>
        <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"><rect x="2" y="3" width="20" height="14" rx="2" /><path d="M8 21h8M12 17v4" /></svg>
        {choosing ? "Choosing…" : "Present"}
      </button>
      <button class="ghost" onclick={onAddPeople}>Add people</button>
    {/if}
    <button class="ghost" class:active={showInfo} onclick={() => { showInfo = !showInfo; newName = group.name; }}>Details</button>
    <MuteButton {muted} onToggle={onToggleMute} />
  </header>

  {#if groupCall && group.joined && !inThisCall && !heldHere}
    <div class="callnote small">
      <span class="dot-live"></span>
      Call in progress with {groupCall.participants.map(nameOf).join(", ")}
      <button class="link" disabled={joining || blocked} onclick={joinCall}>Join</button>
    </div>
  {/if}

  {#if showInfo}
    <div class="info">
      <h3>{group.members.length} {group.members.length === 1 ? "person" : "people"}</h3>
      <ul class="people">
        {#each group.members as m (m.id)}
          {@const p = peerOf(m.id)}
          <li>
            <Avatar id={m.id} name={nameOf(m.id)} size={26} online={m.id === me?.id || !!p?.online} presence={p?.presence} />
            <span>{nameOf(m.id)}</span>
            <span class="muted small">{m.id === me?.id ? "You" : presence(m.id)}</span>
            {#if m.id === me?.id ? me?.version : p?.version}
              {@const v = (m.id === me?.id ? me?.version : p?.version) ?? ""}
              {@const old = !!me && m.id !== me.id && olderVersion(v, me.version)}
              <span class="muted small" class:old title={old ? "An older version than yours: they haven't updated yet" : "HeziPeep version"}>v{v}</span>
            {/if}
            {#if group.joined && m.id !== me?.id}
              <button class="link small danger remove" onclick={() => remove(m.id)}>Remove</button>
            {/if}
          </li>
        {/each}
      </ul>
      {#if group.joined}
        <form class="rename" onsubmit={(e) => { e.preventDefault(); rename(); }}>
          <input bind:value={newName} maxlength="64" aria-label="Group name" />
          <button class="ghost" disabled={!newName.trim() || newName.trim() === group.name}>Rename</button>
        </form>
        <button class="ghost danger" onclick={leave}>Leave group</button>
      {/if}
    </div>
  {/if}

  <div class="messages" bind:this={scroller}>
    {#if hasMore}
      <button class="link older" onclick={loadOlder}>Load older messages</button>
    {/if}
    {#if !loading && items.length === 0}
      <div class="empty muted">No messages yet. Say hello to the group, or drop a file here to send it to everyone.</div>
    {/if}
    {#each items as item, i (item.key)}
      {#if showDay(i)}<div class="day muted small">{day(item.ts)}</div>{/if}
      {#if item.kind === "c"}
        {@const c = item.c}
        <CallLogLine e={c} group action={c.outcome === "missed" && group.joined && !inThisCall && !blocked ? (groupCall ? "Join" : "Call") : null}
          onAction={joinCall} />
      {:else if item.kind === "in"}
        <div class="file-from small muted">{nameOf(item.t.peer_id)}</div>
        <FileCard t={item.t} peerName={nameOf(item.t.peer_id)} onError={(e) => (error = e)} />
      {:else if item.kind === "out"}
        <FileCard t={item.s.t} peerName={group.name} statusText={item.s.text} onCancel={() => cancelAll(item.s.rows)}
          onError={(e) => (error = e)} />
      {:else}
      {@const m = item.m}
      <div class="row" class:out={m.outgoing}>
        <div class="bubble" class:pending={m.outgoing && m.pending === m.recipients && m.recipients > 0}>
          {#if showSender(i)}<div class="sender">{nameOf(m.sender)}</div>{/if}
          <div class="text">{m.text}</div>
          <div class="meta">
            {clock(m.ts)}
            {#if m.outgoing}
              {@const d = delivery(m)}
              {#if m.pending > 0}
                <button class="mark" title={`${d.title} — click to see who it's waiting for`} onclick={() => showWaiting(m)}>{d.mark}</button>
              {:else}
                <span title={d.title}>{d.mark}</span>
              {/if}
            {/if}
          </div>
          {#if m.outgoing && waiting?.id === m.id}
            <div class="waiting small" role="dialog" aria-label="Waiting for">
              {#if waiting.peers.length === 0}
                Delivered to everyone.
              {:else}
                <div>Waiting for:</div>
                {#each waiting.peers as p (p)}
                  <div class="wrow">
                    <span>{nameOf(p)} <span class="muted">· {presence(p)}</span></span>
                    {#if group.joined}<button class="link danger" onclick={() => remove(p)}>Remove from group</button>{/if}
                  </div>
                {/each}
              {/if}
            </div>
          {/if}
        </div>
      </div>
      {/if}
    {/each}
  </div>

  {#if dragging}
    <div class="drop" aria-hidden="true"><div>Drop to send to everyone in {group.name}</div></div>
  {/if}

  {#if error}<div class="error small">{error}</div>{/if}

  {#if group.joined}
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
        placeholder={`Message ${group.name}`}
        onkeydown={onKey}
        oninput={autosize}
      ></textarea>
      <button type="submit" class="primary" disabled={!text.trim()}>Send</button>
    </form>
  {/if}
</section>

<style>
  .chat { display: flex; flex-direction: column; height: 100%; min-height: 0; position: relative; }
  header { display: flex; align-items: center; gap: 12px; padding: 12px 20px; border-bottom: 1px solid var(--line); background: var(--panel); }
  .who { flex: 1; min-width: 0; }
  .name { font-weight: 600; font-size: 15px; }
  .members { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .old { color: #c77d00; font-weight: 600; }
  .call { display: flex; align-items: center; gap: 6px; }
  .call:disabled { opacity: 0.5; }
  .callnote {
    display: flex; align-items: center; gap: 8px; padding: 8px 20px; border-bottom: 1px solid var(--line);
    background: color-mix(in srgb, var(--ok) 10%, var(--panel));
  }
  .dot-live { width: 8px; height: 8px; border-radius: 50%; background: var(--ok); }

  .info { padding: 14px 20px; border-bottom: 1px solid var(--line); background: var(--panel); display: flex; flex-direction: column; gap: 10px; align-items: flex-start; }
  .info h3 { margin: 0; }
  .people { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  .people li { display: flex; align-items: center; gap: 8px; }
  .rename { display: flex; gap: 8px; }
  .danger { color: var(--err); }
  .people .remove { margin-left: auto; }
  .mark { border: 0; background: none; padding: 0; color: inherit; font: inherit; cursor: pointer; text-decoration: underline dotted; }
  .waiting {
    margin-top: 6px; padding: 8px 10px; border-radius: 10px; text-align: left;
    background: var(--panel); color: var(--text); border: 1px solid var(--line);
  }
  .wrow { display: flex; justify-content: space-between; gap: 10px; align-items: baseline; }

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
  .sender { font-size: 12px; font-weight: 600; color: var(--accent); margin-bottom: 2px; }
  .text { white-space: pre-wrap; overflow-wrap: anywhere; line-height: 1.4; }
  .meta { font-size: 11px; opacity: 0.7; text-align: right; margin-top: 2px; display: flex; gap: 4px; justify-content: flex-end; }

  .error { padding: 6px 20px; color: var(--err); }
  .file-from { margin: 6px 0 -2px 4px; }
  .drop {
    position: absolute; inset: 8px; border: 2px dashed var(--accent); border-radius: 14px;
    background: color-mix(in srgb, var(--accent) 10%, var(--bg)); display: grid; place-items: center;
    font-weight: 600; color: var(--accent); pointer-events: none;
  }
  .attach { border: 0; background: none; color: var(--muted); padding: 8px; border-radius: 8px; display: grid; }
  .attach:hover { background: var(--accent-soft); color: var(--accent); }
  .composer { display: flex; gap: 8px; align-items: flex-end; padding: 12px 20px; border-top: 1px solid var(--line); background: var(--panel); }
  .composer textarea { flex: 1; resize: none; font-family: inherit; font-size: 14px; max-height: 160px; line-height: 1.4; }
  .primary:disabled { opacity: 0.5; }
</style>
