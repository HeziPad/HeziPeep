<script lang="ts">
  import { onMount } from "svelte";
  import Chat from "$lib/Chat.svelte";
  import SettingsPanel from "$lib/SettingsPanel.svelte";
  import CallBar from "$lib/CallBar.svelte";
  import IncomingCall from "$lib/IncomingCall.svelte";
  import ShareBar from "$lib/ShareBar.svelte";
  import RecordingBar from "$lib/RecordingBar.svelte";
  import GroupChat from "$lib/GroupChat.svelte";
  import GroupDialog from "$lib/GroupDialog.svelte";
  import { getCurrentWindow, UserAttentionType } from "@tauri-apps/api/window";
  import UpdateBar from "$lib/UpdateBar.svelte";
  import Avatar from "$lib/Avatar.svelte";
  import Welcome from "$lib/Welcome.svelte";
  import ProfileDialog from "$lib/ProfileDialog.svelte";
  import { looks, setLooks } from "$lib/looks.svelte";
  import {
    colorOf, elapsed, getCalls, getGroupCalls, getGroups, onGroupCalls, type GroupCall, getPeers, getSelf, getShares, onCalls, onCallEnded, onCallLog,
    onGroup, onGroupMessage, onMessage, onPeers, onRecording, onShare, getSettings, saveSettings, type RecordingView,
    onTransfer, osLabel, rescan, watchShare, type Calls, type CallView, type Group, type Peer, type SelfInfo, type Settings, type ShareView,
  } from "$lib/api";

  let me = $state<SelfInfo | null>(null);
  let peers = $state<Peer[]>([]);
  let selectedId = $state<string | null>(null);
  let showSettings = $state(false);
  let filter = $state("");
  let scanning = $state(false);
  let calls = $state<Calls>({ active: null, held: null, waiting: null });
  /** The call I'm talking in. */
  const call = $derived(calls.active);
  let settings = $state<Settings | null>(null);
  let shares = $state<ShareView[]>([]);
  /** Recordings of my shares that finished, until closed. */
  let recordings = $state<RecordingView[]>([]);
  let groups = $state<Group[]>([]);
  /** Calls going on in my groups that I'm not in. */
  let groupCalls = $state<GroupCall[]>([]);
  let selectedGroupId = $state<string | null>(null);
  /** "new" = create a group; a group = add people to it. */
  let groupDialog = $state<"new" | Group | null>(null);
  let editingProfile = $state(false);

  // Everyone's name, color and picture, for every Avatar.
  $effect(() => {
    setLooks(groups.flatMap((g) => g.members.map((m) => ({ id: m.id, name: m.name }))));
    setLooks(groups.map((g) => ({ id: g.id, name: g.name })));
    setLooks(peers);
    if (me) {
      looks.me = me.id;
      setLooks([me]);
    }
  });

  // Theme and accent color.
  $effect(() => {
    const root = document.documentElement;
    root.dataset.theme = settings?.theme ?? "system";
    looks.showPictures = settings?.show_pictures ?? true;
    if (me && (settings?.accent_from_color ?? true)) {
      root.style.setProperty("--user-color", colorOf(me.id, me.color));
      root.dataset.accent = "user";
    } else {
      root.style.removeProperty("--user-color");
      delete root.dataset.accent;
    }
  });

  async function profileSaved() {
    me = await getSelf();
    settings = await getSettings();
  }

  async function refreshGroups() {
    groups = await getGroups();
  }

  function selectPeer(id: string) {
    selectedId = id;
    selectedGroupId = null;
    showSettings = false;
  }

  function selectGroup(id: string) {
    selectedGroupId = id;
    selectedId = null;
    showSettings = false;
  }

  function handleShare(s: ShareView) {
    const isNewOffer = !s.outgoing && s.status === "offered" && !shares.some((x) => x.id === s.id);
    const before = shares.find((x) => x.id === s.id);
    const newAsker = s.outgoing && s.control_requests.find((p) => !before?.control_requests.includes(p));
    if (newAsker) {
      // Someone wants to control this PC: make sure the sharer sees it, even in a full-screen app.
      showToast(`${nameOf(newAsker)} asks to control your screen.`);
      getCurrentWindow().requestUserAttention(UserAttentionType.Critical).catch(() => {});
    }
    shares = s.status === "ended" ? shares.filter((x) => x.id !== s.id) : [...shares.filter((x) => x.id !== s.id), s];
    if (s.status === "ended" && s.reason && !s.outgoing) showToast(`${nameOf(s.peer_id)}: ${s.reason}`);
    if (s.status === "ended" && s.outgoing && s.group_id && s.reason?.startsWith("Someone else")) showToast(`${groupName(s.group_id)}: ${s.reason}`);
    // During a call with them, open their screen right away (like a meeting app).
    const inCallWith =
      call?.status === "active" &&
      (call.peer_id === s.peer_id || call.participants.some((p) => p.id === s.peer_id) || (s.group_id !== null && call.group_id === s.group_id));
    if (isNewOffer && inCallWith) {
      watchShare(s.id).catch((e) => showToast(String(e)));
    }
  }
  let toast = $state("");
  let toastTimer: ReturnType<typeof setTimeout> | undefined;

  const nameOf = (id: string) =>
    peers.find((p) => p.id === id)?.name ??
    groups.flatMap((g) => g.members).find((m) => m.id === id)?.name ??
    "Unknown computer";
  const groupName = (id: string | null) => (id ? groups.find((g) => g.id === id)?.name ?? "Group" : null);
  /** What the call bar and messages call this call. */
  const callTitle = (c: CallView) => groupName(c.group_id) ?? nameOf(c.peer_id);
  const incoming = $derived(calls.waiting && calls.waiting.status === "ringing" ? calls.waiting : null);
  const quiet = $derived(settings?.do_not_disturb ?? false);
  /** Group members I can ring into my group call: online, and not in it already. */
  const inviteable = $derived.by(() => {
    const g = call?.group_id ? groups.find((x) => x.id === call.group_id) : null;
    if (!g || !call) return [];
    return g.members
      .filter((m) => m.joined && m.id !== me?.id && !call.participants.some((p) => p.id === m.id))
      .filter((m) => peers.find((p) => p.id === m.id)?.online)
      .map((m) => ({ id: m.id, name: nameOf(m.id) }));
  });

  /** Flip do-not-disturb or invisible (re-reading settings first so nothing else is undone). */
  async function toggle(key: "do_not_disturb" | "invisible") {
    try {
      const cur = await getSettings();
      settings = await saveSettings({ ...cur, [key]: !cur[key] });
    } catch (e) {
      showToast(String(e));
    }
  }

  function showToast(msg: string) {
    toast = msg;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toast = ""), 5000);
  }

  function handleCalls(c: Calls) {
    const isNewIncoming = c.waiting !== null && c.waiting.status === "ringing" && calls.waiting?.id !== c.waiting.id;
    calls = c;
    if (isNewIncoming && !quiet) {
      getCurrentWindow().requestUserAttention(UserAttentionType.Critical).catch(() => {});
    }
  }

  function handleCallEnded(c: CallView) {
    const dur = c.started_ms ? ` · ${elapsed(c.started_ms)}` : "";
    showToast(`${callTitle(c)}: ${c.ended_reason ?? "Call ended."}${dur}`);
  }

  const selected = $derived(peers.find((p) => p.id === selectedId) ?? null);
  const selectedGroup = $derived(groups.find((g) => g.id === selectedGroupId) ?? null);
  const online = $derived(peers.filter((p) => p.online).length);
  const totalUnread = $derived(peers.reduce((n, p) => n + p.unread, 0) + groups.reduce((n, g) => n + g.unread, 0));
  const shown = $derived(
    filter.trim()
      ? peers.filter((p) => (p.name + " " + p.ip).toLowerCase().includes(filter.trim().toLowerCase()))
      : peers,
  );

  $effect(() => {
    document.title = totalUnread ? `(${totalUnread}) HeziPeep` : "HeziPeep";
  });

  async function refreshPeers() {
    peers = await getPeers();
  }

  async function scanNow() {
    scanning = true;
    await rescan();
    setTimeout(() => (scanning = false), 1500);
  }

  onMount(() => {
    const unlisten: (() => void)[] = [];
    (async () => {
      me = await getSelf();
      await refreshPeers();
      settings = await getSettings();
      calls = await getCalls();
      unlisten.push(await onCalls(handleCalls));
      unlisten.push(await onCallEnded(handleCallEnded));
      // Missed calls count as unread.
      unlisten.push(await onCallLog((e) => {
        if (e.read) return;
        if (e.group_id) refreshGroups();
        else refreshPeers();
      }));
      shares = await getShares();
      unlisten.push(await onShare(handleShare));
      unlisten.push(await onRecording((r) => (recordings = [...recordings.filter((x) => x.share_id !== r.share_id || x.files.join() !== r.files.join()), r])));
      unlisten.push(await onPeers((p) => (peers = p)));
      await refreshGroups();
      groupCalls = await getGroupCalls();
      unlisten.push(await onGroupCalls((c) => (groupCalls = c)));
      unlisten.push(await onGroup(() => refreshGroups()));
      unlisten.push(await onGroupMessage((m) => { if (!m.outgoing) refreshGroups(); }));
      // New messages change unread counts.
      unlisten.push(await onMessage((m) => { if (!m.outgoing) refreshPeers(); }));
      // File offers count as unread until answered.
      unlisten.push(await onTransfer((t) => {
        if (t.outgoing || t.rate !== 0) return;
        if (t.group_id) refreshGroups();
        else refreshPeers();
      }));
    })();
    // Local IPs can change (Wi-Fi, cable); refresh them now and then.
    const t = setInterval(async () => (me = await getSelf()), 15000);
    return () => {
      unlisten.forEach((u) => u());
      clearInterval(t);
    };
  });
</script>

<div class="app">
  <aside>
    <header class="me">
      <button class="me-av" title="Edit your profile" aria-label="Edit your profile" onclick={() => (editingProfile = true)} disabled={!me}>
        {#if me}<Avatar id={me.id} size={40} />{/if}
      </button>
      <div class="me-text">
        <div class="me-name">{me?.name ?? "…"}</div>
        <div class="muted small">
          {#if settings?.invisible}<span class="mode">Invisible</span> ·
          {:else if quiet}<span class="mode">Do not disturb</span> · {/if}
          {#if me}{me.ips[0] ?? "No network"}{me.profile ? ` · profile ${me.profile}` : ""}{/if}
        </div>
      </div>
      <button class="icon" class:on={quiet} aria-pressed={quiet} onclick={() => toggle("do_not_disturb")}
        title={quiet ? "Do not disturb is on: calls don't ring. Click to turn off." : "Do not disturb: calls show without ringing"}
        aria-label="Do not disturb">
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
          <path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z" />
        </svg>
      </button>
      <button class="icon" class:on={settings?.invisible} aria-pressed={settings?.invisible ?? false} onclick={() => toggle("invisible")}
        title={settings?.invisible ? "Invisible: others see you as offline. Click to show yourself again." : "Go invisible: appear offline, still get messages and calls"}
        aria-label="Invisible">
        {#if settings?.invisible}
          <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M10.6 5.1A10 10 0 0 1 12 5c7 0 10 7 10 7a17 17 0 0 1-2.4 3.4M6.6 6.6A17 17 0 0 0 2 12s3 7 10 7a9.7 9.7 0 0 0 5.4-1.6M9.9 9.9a3 3 0 0 0 4.2 4.2M3 3l18 18" /></svg>
        {:else}
          <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2"><path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7z" /><circle cx="12" cy="12" r="3" /></svg>
        {/if}
      </button>
      <button class="icon" title="Settings" aria-label="Settings" class:active={showSettings}
        onclick={() => (showSettings = !showSettings)}>
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2">
          <circle cx="12" cy="12" r="3" />
          <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
        </svg>
      </button>
    </header>

    <div class="list-head">
      <span>Groups</span>
      <button class="link" onclick={() => (groupDialog = "new")}>New group</button>
    </div>
    {#if groups.length}
      <ul class="peers groups">
        {#each groups as g (g.id)}
          <li>
            <button class="peer" class:sel={g.id === selectedGroupId && !showSettings} class:off={!g.joined}
              onclick={() => selectGroup(g.id)}>
              <Avatar id={g.id} group />
              <div class="peer-text">
                <div class="peer-name">
                  {g.name}
                  {#if call?.group_id === g.id && call.status === "active"}<span class="live" title="You're in this group's call">● in call</span>
                  {:else if calls.held?.group_id === g.id}<span class="live" title="This group's call is on hold">❚❚ on hold</span>
                  {:else if groupCalls.some((c) => c.group_id === g.id)}<span class="live" title="A call is going on">● call</span>{/if}
                </div>
                <div class="muted small">{g.joined ? `${g.members.length} people` : "You left"}</div>
              </div>
              {#if g.unread}<span class="unread" aria-label={`${g.unread} unread`}>{g.unread > 99 ? "99+" : g.unread}</span>{/if}
            </button>
          </li>
        {/each}
      </ul>
    {:else}
      <p class="muted small hint">Make a group to chat with several people at once.</p>
    {/if}

    <div class="list-head">
      <span>Computers <span class="muted">· {online} online</span></span>
      <button class="link" onclick={scanNow} disabled={scanning}>{scanning ? "Searching…" : "Search again"}</button>
    </div>
    {#if peers.length > 6}
      <input class="filter" placeholder="Filter by name or IP" bind:value={filter} />
    {/if}

    <ul class="peers">
      {#each shown as p (p.id)}
        <li>
          <button class="peer" class:sel={p.id === selectedId && !showSettings} class:off={!p.online}
            onclick={() => selectPeer(p.id)}>
            <Avatar id={p.id} online={p.online} />
            <div class="peer-text">
              <div class="peer-name">{p.name}</div>
              <div class="muted small">{p.online ? `${p.ip} · ${osLabel(p.os)}` : "Offline"}</div>
            </div>
            {#if p.unread}<span class="unread" aria-label={`${p.unread} unread`}>{p.unread > 99 ? "99+" : p.unread}</span>{/if}
          </button>
        </li>
      {/each}
    </ul>

    {#if peers.length === 0}
      <div class="empty">
        <div class="pulse"></div>
        <p><strong>Looking for other computers…</strong></p>
        <p class="muted small">
          Start HeziPeep on another computer. Computers on this network show up by themselves.
          For computers on other subnets, add their IP range in
          <button class="link inline" onclick={() => (showSettings = true)}>Settings</button>.
        </p>
      </div>
    {/if}
  </aside>

  <main>
    {#if call || calls.held}
      <CallBar {call} held={calls.held} titleOf={callTitle} {nameOf} {inviteable} onError={showToast} onInfo={showToast} />
    {/if}
    <UpdateBar {nameOf} onError={showToast} />
    {#each shares as s (s.id)}
      <ShareBar share={s} peerName={nameOf(s.peer_id)} groupName={groupName(s.group_id)} {nameOf} onError={showToast} />
    {/each}
    {#each recordings as r (r.share_id + r.files.join())}
      <RecordingBar rec={r} sendTo={groupName(r.group_id) ?? (r.peer_id ? nameOf(r.peer_id) : null)}
        onClose={() => (recordings = recordings.filter((x) => x !== r))} onError={showToast} onInfo={showToast} />
    {/each}
    <div class="content">
      {#if showSettings}
        <SettingsPanel {me} onSaved={profileSaved} onEditProfile={() => (editingProfile = true)} />
      {:else if selectedGroup}
        <GroupChat group={selectedGroup} {peers} {me} {call} held={calls.held} sharing={shares.some((s) => s.outgoing)} groupCall={groupCalls.find((c) => c.group_id === selectedGroup.id) ?? null}
          onAddPeople={() => (groupDialog = selectedGroup)} onChange={refreshGroups} />
      {:else if selected}
        <Chat peer={selected} {me} canCall={!(calls.active && calls.held)} sharing={shares.some((s) => s.outgoing)} onChange={refreshPeers} />
      {:else}
        <div class="placeholder muted">
          {peers.length ? "Pick a computer on the left to start chatting." : "Other computers running HeziPeep will appear on the left."}
        </div>
      {/if}
    </div>
  </main>

  {#if groupDialog}
    <GroupDialog {peers} group={groupDialog === "new" ? null : groupDialog}
      onClose={() => (groupDialog = null)}
      onDone={async (g) => { groupDialog = null; await refreshGroups(); selectGroup(g.id); }} />
  {/if}
  {#if incoming}
    {#key incoming.id}
      <IncomingCall peerId={incoming.peer_id} groupId={incoming.group_id} peerName={nameOf(incoming.peer_id)} groupName={groupName(incoming.group_id)}
        inCall={calls.active !== null} hasHeld={calls.held !== null} {quiet} onError={showToast} />
    {/key}
  {/if}
  {#if editingProfile && me}
    <ProfileDialog {me} onClose={() => (editingProfile = false)} onSaved={async () => { editingProfile = false; await profileSaved(); }} />
  {/if}
  {#if me && settings && !settings.onboarded}
    <Welcome {me} {settings} onDone={profileSaved} />
  {/if}
  {#if toast}
    <div class="toast" role="status">{toast}</div>
  {/if}
</div>

<style>
  :global(:root) {
    --bg: #f6f7f9;
    --panel: #ffffff;
    --line: #e3e6ea;
    --text: #1c2026;
    --muted: #69717d;
    --accent: #2f6fde;
    --accent-soft: #e6eefc;
    --ok: #1f9d55;
    --err: #c62f2f;
    font-family: system-ui, -apple-system, "Segoe UI", Ubuntu, sans-serif;
    font-size: 14px;
    color: var(--text);
    background: var(--bg);
  }
  /* Dark: chosen, or following the system. */
  :global(:root[data-theme="dark"]) {
    --bg: #15181c;
    --panel: #1d2126;
    --line: #2c3238;
    --text: #e7e9ec;
    --muted: #949ca7;
    --accent: #5b92f0;
    --accent-soft: #23324a;
    --ok: #3cc47c;
    --err: #f07070;
    color-scheme: dark;
  }
  @media (prefers-color-scheme: dark) {
    :global(:root[data-theme="system"]) {
      --bg: #15181c;
      --panel: #1d2126;
      --line: #2c3238;
      --text: #e7e9ec;
      --muted: #949ca7;
      --accent: #5b92f0;
      --accent-soft: #23324a;
      --ok: #3cc47c;
      --err: #f07070;
      color-scheme: dark;
    }
  }
  /* My color as the accent (a bit lighter on dark backgrounds). */
  :global(:root[data-accent="user"]) {
    --accent: var(--user-color);
    --accent-soft: color-mix(in srgb, var(--user-color) 13%, var(--panel));
  }
  :global(:root[data-accent="user"][data-theme="dark"]) {
    --accent: color-mix(in srgb, var(--user-color) 80%, white);
    --accent-soft: color-mix(in srgb, var(--user-color) 24%, var(--panel));
  }
  @media (prefers-color-scheme: dark) {
    :global(:root[data-accent="user"][data-theme="system"]) {
      --accent: color-mix(in srgb, var(--user-color) 80%, white);
      --accent-soft: color-mix(in srgb, var(--user-color) 24%, var(--panel));
    }
  }
  :global(body) { margin: 0; }
  :global(*) { box-sizing: border-box; }
  :global(.muted) { color: var(--muted); }
  :global(.small) { font-size: 12px; }
  :global(.mono) { font-family: ui-monospace, "Cascadia Mono", "DejaVu Sans Mono", monospace; font-size: 12.5px; }
  :global(button) { font: inherit; color: inherit; cursor: pointer; }
  :global(button:disabled) { cursor: default; }
  :global(input), :global(textarea) {
    font: inherit; color: var(--text); background: var(--panel); border: 1px solid var(--line);
    border-radius: 8px; padding: 8px 10px;
  }
  :global(input:focus), :global(textarea:focus), :global(button:focus-visible) { outline: 2px solid var(--accent); outline-offset: 1px; }
  :global(.primary) {
    padding: 8px 14px; border-radius: 8px; border: 1px solid var(--accent);
    background: var(--accent); color: #fff; font-weight: 600;
  }
  :global(.primary:disabled) { opacity: 0.7; }
  :global(.ghost) { padding: 6px 12px; border-radius: 8px; border: 1px solid var(--line); background: var(--panel); }
  :global(.ghost.active) { background: var(--accent-soft); border-color: var(--accent); color: var(--accent); }
  :global(.link) { border: 0; background: none; color: var(--accent); padding: 0; font-size: 12.5px; }
  :global(.link:disabled) { color: var(--muted); }
  :global(h2) { margin: 0 0 4px; font-size: 20px; }
  :global(h3) { margin: 0 0 10px; font-size: 14px; }
  :global(dl) { display: grid; grid-template-columns: 140px 1fr; gap: 8px 16px; margin: 20px 0; }
  :global(dt) { color: var(--muted); }
  :global(dd) { margin: 0; word-break: break-all; }
  :global(.dot) {
    position: absolute; right: -1px; bottom: -1px; width: 11px; height: 11px; border-radius: 50%;
    background: var(--muted); border: 2px solid var(--panel);
  }
  :global(.dot.on) { background: var(--ok); }

  .app { display: grid; grid-template-columns: 300px 1fr; height: 100vh; }
  aside { background: var(--panel); border-right: 1px solid var(--line); display: flex; flex-direction: column; min-height: 0; }
  main { display: flex; flex-direction: column; min-height: 0; min-width: 0; }
  .content { flex: 1; min-height: 0; overflow: auto; }
  .toast {
    position: fixed; bottom: 20px; left: 50%; transform: translateX(-50%); z-index: 60;
    background: var(--text); color: var(--panel); padding: 10px 16px; border-radius: 10px;
    box-shadow: 0 8px 30px rgba(0, 0, 0, 0.25); max-width: 80vw;
  }

  .me { display: flex; align-items: center; gap: 10px; padding: 14px; border-bottom: 1px solid var(--line); }
  .me-text { flex: 1; min-width: 0; }
  .me-name { font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .me-av { border: 0; padding: 0; background: none; border-radius: 50%; display: grid; transition: transform 0.15s; }
  .me-av:hover { transform: scale(1.06); }
  .icon { border: 0; background: none; padding: 6px; border-radius: 6px; color: var(--muted); display: grid; }
  .icon:hover, .icon.active { background: var(--accent-soft); color: var(--accent); }
  .icon.on { background: color-mix(in srgb, #7c5cff 16%, transparent); color: #7c5cff; }
  .mode { color: #7c5cff; font-weight: 600; }

  .list-head { display: flex; justify-content: space-between; align-items: center; padding: 14px 14px 6px; font-weight: 600; font-size: 13px; }
  .link.inline { font-size: inherit; }
  .filter { margin: 4px 14px 8px; }

  .peers { list-style: none; margin: 0; padding: 0 6px; overflow: auto; flex: 1; }
  .peers.groups { flex: 0 1 auto; max-height: 40%; }
  .live { color: var(--ok); font-size: 11px; font-weight: 600; margin-left: 4px; }
  .hint { margin: 0; padding: 0 14px 6px; }
  .peer {
    width: 100%; display: flex; align-items: center; gap: 10px; padding: 8px; border: 0;
    border-radius: 8px; background: none; text-align: left;
  }
  .peer:hover { background: var(--bg); }
  .peer.sel { background: var(--accent-soft); }
  .peer.off .peer-name { color: var(--muted); }
  .peer.off :global(.av) { opacity: 0.6; filter: saturate(0.5); }
  .peer-text { min-width: 0; flex: 1; }
  .peer-name { font-weight: 500; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .unread {
    min-width: 20px; height: 20px; padding: 0 6px; border-radius: 999px; background: var(--accent); color: #fff;
    font-size: 11px; font-weight: 700; display: grid; place-items: center;
  }

  .empty { padding: 20px 20px 28px; text-align: center; }
  .empty p { margin: 6px 0; }
  .pulse {
    width: 14px; height: 14px; margin: 6px auto 14px; border-radius: 50%; background: var(--accent);
    animation: pulse 1.8s ease-out infinite;
  }
  @keyframes pulse {
    0% { box-shadow: 0 0 0 0 color-mix(in srgb, var(--accent) 50%, transparent); }
    100% { box-shadow: 0 0 0 18px transparent; }
  }
  @media (prefers-reduced-motion: reduce) { .pulse { animation: none; } }

  .placeholder { height: 100%; display: grid; place-items: center; padding: 20px; text-align: center; }
</style>
