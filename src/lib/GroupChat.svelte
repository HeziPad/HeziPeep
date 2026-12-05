<script lang="ts">
  import { errorText, t, tn } from "$lib/i18n/index.svelte";
  import { playSound } from "$lib/sounds";
  import Avatar from "$lib/Avatar.svelte";
  import MuteButton from "$lib/MuteButton.svelte";
  import GroupLooksDialog from "$lib/GroupLooksDialog.svelte";
  import MessageBubble from "$lib/MessageBubble.svelte";
  import Composer from "$lib/Composer.svelte";
  import ChatSearch from "$lib/ChatSearch.svelte";
  import { onMount, tick } from "svelte";
  import { ask, open } from "@tauri-apps/plugin-dialog";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import FileCard from "$lib/FileCard.svelte";
  import CallLogLine from "$lib/CallLogLine.svelte";
  import {
    deleteMessage, editMessage, onTyping, react, searchGroupMessages, shownText, olderVersion, getCallLog, onCallLog, type CallLogEntry, getMessageWaiting, removeGroupMember, seen, cancelTransfer, joinGroupCall, startGroupShare, type CallView, type GroupCall, clock, day, getGroupMessages, getGroupTransfers, leaveGroup, markGroupRead, mergeGroupMessage,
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
      if (!msg.includes("canceled")) error = errorText(msg);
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
      error = errorText(e);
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
  let error = $state("");
  let showInfo = $state(false);
  let showSearch = $state(false);
  let newName = $state("");
  let editingLooks = $state(false);
  let scroller: HTMLDivElement | undefined = $state();
  let composer: Composer | undefined = $state();
  let reply = $state<{ id: string; name: string; text: string } | null>(null);
  let editing = $state<{ id: string; text: string } | null>(null);
  /** Who is typing, until when. */
  let typing = $state<Record<string, number>>({});
  let now = $state(Date.now());
  let flashId = $state("");
  const typingNames = $derived(Object.entries(typing).filter(([, until]) => until > now).map(([id]) => nameOf(id)));

  const PAGE = 100;

  const peerOf = (id: string) => peers.find((p) => p.id === id);
  /** Live name if we can see them, else the name the group knows. */
  const nameOf = (id: string) =>
    id === me?.id ? t("chat.you") : peerOf(id)?.name ?? group.members.find((m) => m.id === id)?.name ?? t("chat.someone");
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
      error = errorText(e);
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
      reply = null;
      editing = null;
      typing = {};
      showInfo = false;
      showSearch = false;
      load(id);
      composer?.focus();
    }
  });

  async function send(text: string, mentions: string[]) {
    error = "";
    messages = mergeGroupMessage(messages, await sendGroupMessage(group.id, text, reply?.id ?? null, mentions));
    playSound("sent");
    await toBottom();
  }

  const scope = $derived({ groupId: group.id });
  /** Members I can @mention: joined, not me, by their current name. */
  const mentionable = $derived(group.members.filter((m) => m.joined && m.id !== me?.id).map((m) => ({ id: m.id, name: peerOf(m.id)?.name ?? m.name })));

  function startReply(m: GroupMessage) {
    editing = null;
    reply = { id: m.id, name: nameOf(m.sender), text: shownText(m) };
  }

  function startEdit(m: GroupMessage) {
    reply = null;
    editing = { id: m.id, text: shownText(m) };
  }

  function editLast() {
    const m = [...messages].reverse().find((x) => x.outgoing && !x.deleted);
    if (m) startEdit(m);
  }

  async function removeMsg(m: GroupMessage) {
    const ok = await ask(t("chat.deleteGroupQ"), { title: t("chat.deleteMsg"), kind: "warning", okLabel: t("chat.delete"), cancelLabel: t("common.cancel") });
    if (!ok) return;
    try {
      await deleteMessage(scope, m.id);
    } catch (e) {
      error = errorText(e);
    }
  }

  async function reactTo(m: GroupMessage, emoji: string, on: boolean) {
    try {
      await react(scope, m.id, emoji, on);
    } catch (e) {
      error = errorText(e);
    }
  }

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

  async function sendPaths(paths: string[]) {
    if (!paths.length || !group.joined) return;
    error = "";
    try {
      (await sendGroupFiles(group.id, paths)).forEach((x) => (transfers = mergeTransfer(transfers, x)));
      await toBottom();
    } catch (e) {
      error = errorText(e);
    }
  }

  async function pickFiles() {
    const picked = await open({ multiple: true, directory: false, title: t("chat.sendFilesTo", { name: group.name }) });
    if (picked) await sendPaths(Array.isArray(picked) ? picked : [picked]);
  }


  async function rename() {
    error = "";
    try {
      await renameGroup(group.id, newName);
      onChange();
    } catch (e) {
      error = errorText(e);
    }
  }

  /** "Online", or when we last saw them (an old identity is never seen again). */
  function presence(id: string): string {
    const p = peerOf(id);
    if (p?.online) return t("grp.online");
    if (!p) return t("grp.neverSeen");
    return t("chat.offlineSeen", { ago: seen(p.last_seen_secs) });
  }

  async function remove(id: string) {
    const ok = await ask(
      t("grp.removeQ", { name: nameOf(id), group: group.name }),
      { title: t("grp.removeTitle"), kind: "warning", okLabel: t("grp.remove"), cancelLabel: t("common.cancel") },
    );
    if (!ok) return;
    error = "";
    try {
      await removeGroupMember(group.id, id);
      waiting = null;
      onChange();
    } catch (e) {
      error = errorText(e);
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
      error = errorText(e);
    }
  }

  async function leave() {
    const ok = await ask(t("grp.leaveQ", { group: group.name }), { title: t("grp.leaveTitle"), kind: "warning", okLabel: t("grp.leave"), cancelLabel: t("common.cancel") });
    if (!ok) return;
    error = "";
    try {
      await leaveGroup(group.id);
      onChange();
    } catch (e) {
      error = errorText(e);
    }
  }

  onMount(() => {
    const unlisten: (() => void)[] = [];
    onTyping((e) => {
      if (e.group_id === group.id) typing = { ...typing, [e.peer_id]: Date.now() + 5000 };
    }).then((u) => unlisten.push(u));
    const clockTimer = setInterval(() => (now = Date.now()), 1000);
    unlisten.push(() => clearInterval(clockTimer));
    onGroupMessage(async (m) => {
      if (m.group_id !== group.id) return;
      const stick = nearBottom();
      if (!m.outgoing && typing[m.sender] && !messages.some((x) => x.id === m.id)) typing = { ...typing, [m.sender]: 0 };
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
    onTransfer(async (tr) => {
      if (tr.group_id !== group.id) return;
      const isNew = !transfers.some((x) => x.id === tr.id && x.outgoing === tr.outgoing);
      const stick = nearBottom();
      transfers = mergeTransfer(transfers, tr);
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
    const parts = [t("grp.sentTo", { done, n })];
    if (active) parts.push(t("grp.downloading", { n: active }) + (rate ? ` · ${t("file.rate", { rate: size(rate) })}` : ""));
    if (offered) parts.push(t("grp.notAccepted", { n: offered }));
    if (pending) parts.push(t("grp.offline", { n: pending }));
    const refused = count("declined", "canceled", "failed");
    if (refused) parts.push(t("grp.refused", { n: refused }));
    const first: Transfer = { ...rows[0], status, rate, bytes: Math.floor(rows.reduce((s, r) => s + r.bytes, 0) / n) };
    return { t: first, rows, text: done === n ? t("grp.sentAll", { n }) : parts.join(" · ") };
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
    if (m.recipients === 0 || m.pending === 0) return { mark: "✓", title: t("grp.deliveredAll") };
    if (got === 0) return { mark: "🕓", title: t("chat.waitingDelivery") };
    return { mark: `✓ ${got}/${m.recipients}`, title: t("grp.deliveredSome", { got, n: m.recipients }) };
  }
</script>

<svelte:window onkeydown={(e) => { if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f") { e.preventDefault(); showSearch = true; } }} />

{#if editingLooks}
  <GroupLooksDialog {group} onClose={() => (editingLooks = false)} onSaved={() => { editingLooks = false; onChange(); }} />
{/if}

<section class="chat">
  <header class="fixbar">
    <Avatar id={group.id} group size={38} />
    <div class="who grow">
      <div class="name" dir="auto">{group.name}</div>
      <div class="muted small members">
        {#if group.joined}
          <bdi>{others.map((m) => nameOf(m.id)).join(", ") || t("grp.onlyYou")}</bdi> · {t("app.online", { n: onlineCount })}
        {:else}
          {t("grp.youLeft")}
        {/if}
      </div>
    </div>
    {#if group.joined}
      <button class="ghost call" disabled={joining || inThisCall || blocked} onclick={joinCall}
        title={inThisCall ? t("grp.inThisCall") : heldHere ? t("grp.offHold") : blocked ? t("chat.endHeldFirst")
          : call ? t("grp.holdAndJoin") : groupCall ? t("grp.joinTheCall") : t("grp.startCall")}>
        <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"><path d="M22 16.9v3a2 2 0 0 1-2.2 2 19.8 19.8 0 0 1-8.6-3.1 19.5 19.5 0 0 1-6-6A19.8 19.8 0 0 1 2.1 4.2 2 2 0 0 1 4.1 2h3a2 2 0 0 1 2 1.7c.1.9.4 1.8.7 2.7a2 2 0 0 1-.5 2.1L8 9.8a16 16 0 0 0 6 6l1.3-1.3a2 2 0 0 1 2.1-.4c.9.3 1.8.6 2.7.7a2 2 0 0 1 1.7 2z" /></svg>
        {joining ? t("grp.joining") : heldHere ? t("grp.resumeCall") : groupCall ? t("grp.joinCall") : t("chat.call")}
      </button>
      <button class="ghost call" disabled={sharing || choosing} onclick={present}
        title={sharing ? t("chat.alreadySharing") : t("grp.presentTitle")}>
        <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"><rect x="2" y="3" width="20" height="14" rx="2" /><path d="M8 21h8M12 17v4" /></svg>
        {choosing ? t("chat.choosing") : t("grp.present")}
      </button>
      <button class="ghost" onclick={onAddPeople}>{t("grp.addPeople")}</button>
    {/if}
    <button class="ghost" class:active={showInfo} onclick={() => { showInfo = !showInfo; newName = group.name; }}>{t("chat.details")}</button>
    <button class="ghost icon-btn" class:active={showSearch} onclick={() => (showSearch = !showSearch)} title={t("grp.search")} aria-label={t("grp.searchLabel")}>
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7" /><path d="M21 21l-4.3-4.3" /></svg>
    </button>
    <MuteButton {muted} onToggle={onToggleMute} />
  </header>

  {#if groupCall && group.joined && !inThisCall && !heldHere}
    <div class="callnote small">
      <span class="dot-live"></span>
      {t("grp.callInProgress", { names: groupCall.participants.map(nameOf).join(", ") })}
      <button class="link" disabled={joining || blocked} onclick={joinCall}>{t("grp.join")}</button>
    </div>
  {/if}

  {#if showSearch}
    <ChatSearch search={async (q) => (await searchGroupMessages(group.id, q)).map((m) => ({ id: m.id, ts: m.ts, who: nameOf(m.sender), text: shownText(m) }))}
      onPick={(id) => jump(id)} onClose={() => (showSearch = false)} />
  {/if}

  {#if showInfo}
    <div class="info">
      <h3>{tn("app.peopleCount", group.members.length)}</h3>
      <ul class="people">
        {#each group.members as m (m.id)}
          {@const p = peerOf(m.id)}
          <li>
            <Avatar id={m.id} name={nameOf(m.id)} size={26} online={m.id === me?.id || !!p?.online} presence={p?.presence} />
            <span dir="auto">{nameOf(m.id)}</span>
            <span class="muted small">{m.id === me?.id ? t("chat.you") : presence(m.id)}</span>
            {#if m.id === me?.id ? me?.version : p?.version}
              {@const v = (m.id === me?.id ? me?.version : p?.version) ?? ""}
              {@const old = !!me && m.id !== me.id && olderVersion(v, me.version)}
              <span class="muted small" class:old title={old ? t("grp.olderVersion") : t("grp.version")}>v{v}</span>
            {/if}
            {#if group.joined && m.id !== me?.id}
              <button class="link small danger remove" onclick={() => remove(m.id)}>{t("grp.remove")}</button>
            {/if}
          </li>
        {/each}
      </ul>
      {#if group.joined}
        <form class="rename" onsubmit={(e) => { e.preventDefault(); rename(); }}>
          <input bind:value={newName} maxlength="64" dir="auto" aria-label={t("gd.name")} />
          <button class="ghost" disabled={!newName.trim() || newName.trim() === group.name}>{t("grp.rename")}</button>
        </form>
        <button class="ghost" onclick={() => (editingLooks = true)}>{t("grp.looks")}</button>
        <button class="ghost danger" onclick={leave}>{t("grp.leaveTitle")}</button>
      {/if}
    </div>
  {/if}

  <div class="messages" bind:this={scroller}>
    {#if hasMore}
      <button class="link older" onclick={loadOlder}>{t("chat.loadOlder")}</button>
    {/if}
    {#if !loading && items.length === 0}
      <div class="empty muted">{t("grp.empty")}</div>
    {/if}
    {#each items as item, i (item.key)}
      {#if showDay(i)}<div class="day muted small">{day(item.ts)}</div>{/if}
      {#if item.kind === "c"}
        {@const c = item.c}
        <CallLogLine e={c} group action={c.outcome === "missed" && group.joined && !inThisCall && !blocked ? (groupCall ? t("grp.join") : t("chat.call")) : null}
          onAction={joinCall} />
      {:else if item.kind === "in"}
        <div class="file-from small muted" dir="auto">{nameOf(item.t.peer_id)}</div>
        <FileCard t={item.t} peerName={nameOf(item.t.peer_id)} onError={(e) => (error = e)} />
      {:else if item.kind === "out"}
        <FileCard t={item.s.t} peerName={group.name} statusText={item.s.text} onCancel={() => cancelAll(item.s.rows)}
          onError={(e) => (error = e)} />
      {:else}
      {@const m = item.m}
      {@const r = m.reply_to ? messages.find((x) => x.id === m.reply_to) : null}
      <MessageBubble id={m.id} outgoing={m.outgoing} text={shownText(m)} deleted={m.deleted} edited={m.edited_text !== null}
        reactions={m.reactions} pending={m.outgoing && m.pending === m.recipients && m.recipients > 0} flash={flashId === m.id}
        sender={showSender(i) ? nameOf(m.sender) : null}
        mentionNames={[...mentionable.map((x) => x.name), me?.name ?? ""]} mentionsMe={!!me && m.mentions.includes(me.id)}
        reply={m.reply_to ? { id: m.reply_to, name: r ? nameOf(r.sender) : "", text: r ? (r.deleted ? t("chat.deletedMsg") : shownText(r)) : "" } : null}
        {nameOf} onReply={() => startReply(m)} onReact={(e, on) => reactTo(m, e, on)}
        onEdit={m.outgoing && group.joined ? () => startEdit(m) : undefined} onDelete={m.outgoing && group.joined ? () => removeMsg(m) : undefined} onJump={jump}>
        {#snippet meta()}
          {clock(m.ts)}
          {#if m.outgoing}
            {@const d = delivery(m)}
            {#if m.pending > 0}
              <button class="mark" title={t("grp.waitingClick", { title: d.title })} onclick={() => showWaiting(m)}>{d.mark}</button>
            {:else}
              <span title={d.title}>{d.mark}</span>
            {/if}
          {/if}
        {/snippet}
      </MessageBubble>
      {#if m.outgoing && waiting?.id === m.id}
        <div class="row out">
            <div class="waiting small" role="dialog" aria-label={t("grp.waitingFor")}>
              {#if waiting.peers.length === 0}
                {t("grp.deliveredAllDot")}
              {:else}
                <div>{t("grp.waitingForColon")}</div>
                {#each waiting.peers as p (p)}
                  <div class="wrow">
                    <span><bdi>{nameOf(p)}</bdi> <span class="muted">· {presence(p)}</span></span>
                    {#if group.joined}<button class="link danger" onclick={() => remove(p)}>{t("grp.removeFrom")}</button>{/if}
                  </div>
                {/each}
              {/if}
            </div>
        </div>
      {/if}
      {/if}
    {/each}
  </div>

  {#if dragging}
    <div class="drop" aria-hidden="true"><div>{t("grp.dropTo", { group: group.name })}</div></div>
  {/if}

  {#if error}<div class="error small">{error}</div>{/if}

  {#if group.joined}
    {#if typingNames.length}
      <div class="typing small muted"><span class="dots"><i></i><i></i><i></i></span>
        {typingNames.length === 1 ? t("chat.typing", { name: typingNames[0] }) : typingNames.length === 2 ? t("chat.typing2", { a: typingNames[0], b: typingNames[1] }) : t("chat.typingMany")}</div>
    {/if}
    <Composer bind:this={composer} {scope} placeholder={t("chat.messageTo", { name: group.name })} members={mentionable} bind:reply bind:editing
      onSend={send} onSaveEdit={(id, text) => editMessage(scope, id, text)} onFiles={sendPaths} onPickFiles={pickFiles}
      onEditLast={editLast} onError={(e) => (error = e)} />
  {/if}
</section>

<style>
  .chat { display: flex; flex-direction: column; height: 100%; min-height: 0; position: relative; }
  header {
    display: flex; align-items: center; gap: 12px; padding: 12px 20px; background: var(--panel);
    box-shadow: var(--shadow-1); position: relative; z-index: 2;
  }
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

  .info { padding: 14px 20px; border-top: 1px solid var(--line); background: var(--panel); box-shadow: var(--shadow-1); position: relative; z-index: 1; display: flex; flex-direction: column; gap: 10px; align-items: flex-start; }
  .info h3 { margin: 0; }
  .people { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  .people li { display: flex; align-items: center; gap: 8px; }
  .rename { display: flex; gap: 8px; }
  .danger { color: var(--err); }
  .people .remove { margin-inline-start: auto; }
  .mark { border: 0; background: none; padding: 0; color: inherit; font: inherit; cursor: pointer; text-decoration: underline dotted; }
  .waiting {
    margin-top: 6px; padding: 8px 10px; border-radius: 10px; text-align: start;
    background: var(--panel); color: var(--text); border: 1px solid var(--line);
  }
  .wrow { display: flex; justify-content: space-between; gap: 10px; align-items: baseline; }

  .messages { flex: 1; overflow-y: auto; padding: 16px 20px; display: flex; flex-direction: column; gap: 6px; }
  :global(:root[data-pattern="on"]) .messages { background-image: var(--pattern); background-attachment: local; }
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
  .row { display: flex; }
  .row.out { justify-content: flex-end; }

  .error { padding: 6px 20px; color: var(--err); }
  .file-from { margin-block: 6px -2px; margin-inline: 4px 0; }
  .drop {
    position: absolute; inset: 8px; border: 2px dashed var(--accent); border-radius: 14px;
    background: color-mix(in srgb, var(--accent) 10%, var(--bg)); display: grid; place-items: center;
    font-weight: 600; color: var(--accent-strong); pointer-events: none;
  }
</style>
