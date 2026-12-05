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
  import { getCurrentWindow, LogicalSize, UserAttentionType } from "@tauri-apps/api/window";
  import UpdateBar from "$lib/UpdateBar.svelte";
  import Avatar from "$lib/Avatar.svelte";
  import Chick from "$lib/Chick.svelte";
  import Welcome from "$lib/Welcome.svelte";
  import QuickSwitcher from "$lib/QuickSwitcher.svelte";
  import { playSound, soundPrefs } from "$lib/sounds";
  import ProfileDialog from "$lib/ProfileDialog.svelte";
  import StatusMenu from "$lib/StatusMenu.svelte";
  import { looks, setLooks } from "$lib/looks.svelte";
  import { errorText, setLanguage, t, tn } from "$lib/i18n/index.svelte";
  import {
    accentFrom, colorOf, onPeep, getPresence, notify, onOpenChat, onPresence, onSettingsChanged, presenceLabel, setUnread, size, type PresenceView, elapsed, getCalls, getGroupCalls, getGroups, onGroupCalls, type GroupCall, getPeers, getSelf, getShares, onCalls, onCallEnded, onCallLog,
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
  /** Which list the sidebar shows (remembered). */
  let tab = $state<"people" | "groups">(localStorage.getItem("peeps.tab") === "groups" ? "groups" : "people");
  $effect(() => localStorage.setItem("peeps.tab", tab));
  let settingsPanel = $state<SettingsPanel | null>(null);
  let switcher = $state(false);
  /** "new" = create a group; a group = add people to it. */
  let groupDialog = $state<"new" | Group | null>(null);
  let editingProfile = $state(false);
  let showStatus = $state(false);
  /** How others see me right now (may be "away" by itself). */
  let presence = $state<PresenceView | null>(null);

  /** Is this chat on screen right now (window focused and the chat open)? */
  const chatOnScreen = (id: string) =>
    document.hasFocus() && !showSettings && (selectedId === id || selectedGroupId === id);

  /** Messages already announced (edits and reactions send the message again). */
  const announced = new Set<string>();
  function firstTime(key: string) {
    if (announced.has(key)) return false;
    if (announced.size > 5000) announced.clear();
    announced.add(key);
    return true;
  }

  type NotifyKind = "notify_messages" | "notify_groups" | "notify_files" | "notify_calls" | "notify_peeps";
  /** The window content shakes for a Peep (the window itself too, where the system allows it). */
  let shaking = $state(false);
  /** Show a desktop notification if the settings allow it and the chat isn't on screen. */
  /** `mention`: they named me, so it shows even in a muted group. */
  function popUp(kind: NotifyKind, chat: { peer_id?: string; group_id?: string }, title: string, body: string, urgent = false, mention = false) {
    const s = settings;
    const chatId = chat.group_id ?? chat.peer_id ?? "";
    if (!s || s.presence === "busy") return;
    if (chatOnScreen(chatId) && !urgent) return;
    if (s.flash_taskbar && !document.hasFocus()) {
      getCurrentWindow().requestUserAttention(urgent ? UserAttentionType.Critical : UserAttentionType.Informational).catch(() => {});
    }
    if (!s.notifications || (!s[kind] && !mention) || (s.muted_chats.includes(chatId) && !mention)) return;
    if (urgent && document.hasFocus()) return; // the ringing dialog is already in front of them
    notify(title, body, chat, urgent).catch(() => {});
  }

  async function toggleMute(id: string) {
    try {
      const cur = await getSettings();
      const muted = cur.muted_chats.includes(id) ? cur.muted_chats.filter((x) => x !== id) : [...cur.muted_chats, id];
      settings = await saveSettings({ ...cur, muted_chats: muted });
    } catch (e) {
      showToast(errorText(e));
    }
  }

  /** File offers already announced (events repeat while they're waiting). */
  const announcedOffers = new Set<string>();

  // Everyone's name, color and picture, for every Avatar.
  $effect(() => {
    // One call, most current last: a member's stored name loses to the person's live one.
    setLooks([
      ...groups.flatMap((g) => g.members.map((m) => ({ id: m.id, name: m.name }))),
      ...groups.map((g) => ({ id: g.id, name: g.name, color: g.color ?? "", avatar: g.avatar ?? "" })),
      ...peers,
      ...(me ? [me] : []),
    ]);
    if (me) looks.me = me.id;
  });

  // Theme and accent color.
  const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");
  let systemDark = $state(darkQuery.matches);
  darkQuery.addEventListener("change", (e) => (systemDark = e.matches));
  // Set before the first paint so a dark system doesn't flash light while settings load.
  document.documentElement.dataset.scheme = darkQuery.matches ? "dark" : "light";
  // UI language (and with it left-to-right or right-to-left).
  $effect(() => {
    if (settings) setLanguage(settings.language);
  });

  $effect(() => {
    const root = document.documentElement;
    const theme = settings?.theme ?? "system";
    const dark = theme === "dark" || (theme === "system" && systemDark);
    root.dataset.theme = theme;
    root.dataset.scheme = dark ? "dark" : "light";
    root.dataset.pattern = (settings?.chat_pattern ?? true) ? "on" : "off";
    looks.showPictures = settings?.show_pictures ?? true;
    looks.inlineImages = settings?.inline_images ?? true;
    looks.showReactions = settings?.show_reactions ?? true;
    if (settings) {
      Object.assign(soundPrefs, {
        on: settings.sounds, volume: settings.sound_volume / 100, message: settings.sound_message, sent: settings.sound_sent,
        ringtone: settings.ringtone, calls: settings.sound_calls, peep: settings.sound_peep, busy: settings.presence === "busy",
      });
    }
    const mine = me && (settings?.accent_from_color ?? true) ? accentFrom(colorOf(me.id, me.color), dark) : null;
    if (mine) {
      root.style.setProperty("--accent", mine.accent);
      root.style.setProperty("--accent-strong", mine.strong);
      root.style.setProperty("--on-accent", mine.on);
      root.dataset.accent = "user";
    } else {
      for (const v of ["--accent", "--accent-strong", "--on-accent"]) root.style.removeProperty(v);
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

  /** Settings with changes not applied asks first (Apply / Discard / Keep editing), like a game. */
  async function leaveSettings(): Promise<boolean> {
    if (!showSettings || !settingsPanel) return true;
    if (!(await settingsPanel.confirmLeave())) return false;
    showSettings = false;
    return true;
  }

  async function toggleSettings() {
    if (!showSettings) showSettings = true;
    else await leaveSettings();
  }

  async function selectPeer(id: string) {
    if (!(await leaveSettings())) return;
    selectedId = id;
    selectedGroupId = null;
    tab = "people";
  }

  async function selectGroup(id: string) {
    if (!(await leaveSettings())) return;
    selectedGroupId = id;
    selectedId = null;
    tab = "groups";
  }

  function handleShare(s: ShareView) {
    const isNewOffer = !s.outgoing && s.status === "offered" && !shares.some((x) => x.id === s.id);
    const before = shares.find((x) => x.id === s.id);
    const newAsker = s.outgoing && s.control_requests.find((p) => !before?.control_requests.includes(p));
    if (newAsker) {
      // Someone wants to control this PC: make sure the sharer sees it, even in a full-screen app.
      showToast(t("app.asksControl", { name: nameOf(newAsker) }));
      getCurrentWindow().requestUserAttention(UserAttentionType.Critical).catch(() => {});
    }
    shares = s.status === "ended" ? shares.filter((x) => x.id !== s.id) : [...shares.filter((x) => x.id !== s.id), s];
    if (s.status === "ended" && s.reason && !s.outgoing) showToast(`${nameOf(s.peer_id)}: ${errorText(s.reason)}`);
    if (s.status === "ended" && s.outgoing && s.group_id && s.reason?.startsWith("Someone else")) showToast(`${groupName(s.group_id)}: ${errorText(s.reason)}`);
    // During a call with them, open their screen right away (like a meeting app).
    const inCallWith =
      call?.status === "active" &&
      (call.peer_id === s.peer_id || call.participants.some((p) => p.id === s.peer_id) || (s.group_id !== null && call.group_id === s.group_id));
    if (isNewOffer && inCallWith) {
      watchShare(s.id).catch((e) => showToast(errorText(e)));
    }
  }
  let toast = $state("");
  let toastTimer: ReturnType<typeof setTimeout> | undefined;

  const nameOf = (id: string) =>
    peers.find((p) => p.id === id)?.name ??
    groups.flatMap((g) => g.members).find((m) => m.id === id)?.name ??
    t("common.unknownComputer");
  const groupName = (id: string | null) => (id ? groups.find((g) => g.id === id)?.name ?? t("common.group") : null);
  /** What the call bar and messages call this call. */
  const callTitle = (c: CallView) => groupName(c.group_id) ?? nameOf(c.peer_id);
  const incoming = $derived(calls.waiting && calls.waiting.status === "ringing" ? calls.waiting : null);
  /** Busy: calls show without ringing, no pop-ups. */
  const quiet = $derived(settings?.presence === "busy");
  /** Group members I can ring into my group call: online, and not in it already. */
  const inviteable = $derived.by(() => {
    const g = call?.group_id ? groups.find((x) => x.id === call.group_id) : null;
    if (!g || !call) return [];
    return g.members
      .filter((m) => m.joined && m.id !== me?.id && !call.participants.some((p) => p.id === m.id))
      .filter((m) => peers.find((p) => p.id === m.id)?.online)
      .map((m) => ({ id: m.id, name: nameOf(m.id) }));
  });


  function showToast(msg: string) {
    toast = msg;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toast = ""), 5000);
  }

  function handleCalls(c: Calls) {
    const isNewIncoming = c.waiting !== null && c.waiting.status === "ringing" && calls.waiting?.id !== c.waiting.id;
    // A blip when someone joins or leaves the call I'm talking in.
    const was = calls.active, now = c.active;
    if (now?.status === "active") {
      const before = new Set(was?.id === now.id && was.status === "active" ? was.participants.map((p) => p.id) : []);
      const after = new Set(now.participants.map((p) => p.id));
      if ([...after].some((id) => !before.has(id))) playSound("join");
      else if ([...before].some((id) => !after.has(id))) playSound("leave");
    }
    calls = c;
    if (isNewIncoming && c.waiting && !quiet) {
      const w = c.waiting;
      getCurrentWindow().requestUserAttention(UserAttentionType.Critical).catch(() => {});
      const who = nameOf(w.peer_id);
      const g = groupName(w.group_id);
      popUp("notify_calls", w.group_id ? { group_id: w.group_id } : { peer_id: w.peer_id },
        g ? t("app.callIn", { group: g }) : t("app.isCalling", { name: who }), g ? t("app.isCallingGroup", { name: who }) : t("app.clickToAnswer"), true);
    }
  }

  function handleCallEnded(c: CallView) {
    if (c.started_ms) playSound("leave");
    const dur = c.started_ms ? ` · ${elapsed(c.started_ms)}` : "";
    showToast(`${callTitle(c)}: ${c.ended_reason ? errorText(c.ended_reason) : t("app.callEnded")}${dur}`);
  }

  const selected = $derived(peers.find((p) => p.id === selectedId) ?? null);
  const selectedGroup = $derived(groups.find((g) => g.id === selectedGroupId) ?? null);
  const online = $derived(peers.filter((p) => p.online).length);
  const totalUnread = $derived(peers.reduce((n, p) => n + p.unread, 0) + groups.reduce((n, g) => n + g.unread, 0));
  const byName = (a: { name: string }, b: { name: string }) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
  /** Newest received message on top; then online people; then by name. */
  const sortedPeers = $derived(
    [...peers].sort((a, b) => b.last_in - a.last_in || Number(b.online) - Number(a.online) || byName(a, b)),
  );
  const sortedGroups = $derived([...groups].sort((a, b) => b.last_in - a.last_in || b.last_ts - a.last_ts || byName(a, b)));
  /** How many chats in each tab have something unread. */
  const unreadPeople = $derived(peers.filter((p) => p.unread > 0).length);
  const unreadGroups = $derived(groups.filter((g) => g.unread > 0).length);
  const shown = $derived(
    filter.trim()
      ? sortedPeers.filter((p) => (p.name + " " + p.ip).toLowerCase().includes(filter.trim().toLowerCase()))
      : sortedPeers,
  );
  const shownGroups = $derived(
    filter.trim() ? sortedGroups.filter((g) => g.name.toLowerCase().includes(filter.trim().toLowerCase())) : sortedGroups,
  );

  $effect(() => {
    document.title = totalUnread ? `(${totalUnread}) Peeps` : "Peeps";
    setUnread(totalUnread).catch(() => {});
  });

  async function refreshPeers() {
    peers = await getPeers();
  }

  async function scanNow() {
    scanning = true;
    await rescan();
    setTimeout(() => (scanning = false), 1500);
  }

  // Bars (chat header, call, share, recording, update) never squeeze or wrap: the window's minimum
  // width follows the widest one. In a bar (`.fixbar`) only the `.grow` part (a name, a text) may
  // shrink, down to its text or GROW_MIN, with "…"; everything else keeps its full size.
  const GROW_MIN = 240;
  let mainEl = $state<HTMLElement | null>(null);
  let minWidth = 0;

  /** Width of the text inside `el`, as laid out on one line (even where it's cut off). */
  /** Direction-neutral: right to left, cut-off text runs past the box's left edge instead. */
  function textWidth(el: HTMLElement) {
    let left = Infinity, right = -Infinity;
    const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    const range = document.createRange();
    for (let n = walk.nextNode(); n; n = walk.nextNode()) {
      if (!n.textContent?.trim()) continue;
      range.selectNodeContents(n);
      for (const r of range.getClientRects()) {
        left = Math.min(left, r.left);
        right = Math.max(right, r.right);
      }
    }
    return right > left ? right - left : 0;
  }

  /** The narrowest a bar can be with everything but its `.grow` parts at full size. */
  function barWidth(bar: HTMLElement) {
    const cs = getComputedStyle(bar);
    const kids = [...bar.children].filter((k): k is HTMLElement => {
      const ks = getComputedStyle(k);
      return k instanceof HTMLElement && ks.display !== "none" && ks.position !== "absolute" && ks.position !== "fixed";
    });
    let w = parseFloat(cs.paddingLeft) + parseFloat(cs.paddingRight) + (parseFloat(cs.columnGap) || 0) * Math.max(0, kids.length - 1);
    for (const k of kids) {
      const ks = getComputedStyle(k);
      w += parseFloat(ks.marginLeft) + parseFloat(ks.marginRight);
      w += k.classList.contains("grow") ? Math.min(GROW_MIN, Math.ceil(textWidth(k))) : k.getBoundingClientRect().width;
    }
    return w;
  }

  let fitQueued = false;
  function fitWindow() {
    if (fitQueued) return;
    fitQueued = true;
    requestAnimationFrame(async () => {
      fitQueued = false;
      if (!mainEl) return;
      const bars = [...mainEl.querySelectorAll<HTMLElement>(".fixbar")];
      const need = Math.max(0, ...bars.map(barWidth));
      // Everything beside the chat side (sidebar, margins) plus the widest bar.
      const outside = document.documentElement.clientWidth - mainEl.clientWidth;
      const want = Math.max(640, Math.ceil(outside + need));
      if (Math.abs(want - minWidth) < 4) return;
      minWidth = want;
      const win = getCurrentWindow();
      await win.setMinSize(new LogicalSize(want, 420)).catch(() => {});
      if (window.innerWidth < want) await win.setSize(new LogicalSize(want, window.innerHeight)).catch(() => {});
    });
  }

  $effect(() => {
    const el = mainEl;
    if (!el) return;
    const obs = new MutationObserver(fitWindow);
    obs.observe(el, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ["class"] });
    window.addEventListener("resize", fitWindow);
    document.fonts.ready.then(fitWindow);
    fitWindow();
    return () => {
      obs.disconnect();
      window.removeEventListener("resize", fitWindow);
    };
  });

  onMount(() => {
    const unlisten: (() => void)[] = [];
    (async () => {
      me = await getSelf();
      await refreshPeers();
      settings = await getSettings();
      calls = await getCalls();
      unlisten.push(await onCalls(handleCalls));
      unlisten.push(await onPeep((id) => {
        if (settings?.presence === "busy") return;
        playSound("peep");
        if (settings?.shake_on_peep) {
          shaking = false;
          requestAnimationFrame(() => (shaking = true));
          setTimeout(() => (shaking = false), 700);
        }
        popUp("notify_peeps", { peer_id: id }, t("app.peepedYou", { name: nameOf(id) }), "🐥 Peep!");
      }));
      unlisten.push(await onCallEnded(handleCallEnded));
      // Missed calls count as unread.
      unlisten.push(await onCallLog((e) => {
        if (e.read) return;
        if (e.outcome === "missed") {
          popUp("notify_calls", e.group_id ? { group_id: e.group_id } : { peer_id: e.peer_id },
            t("app.missedCall"), e.group_id ? `${groupName(e.group_id)}${e.peer_id ? ` (${nameOf(e.peer_id)})` : ""}` : nameOf(e.peer_id));
        }
        if (e.group_id) refreshGroups();
        else refreshPeers();
      }));
      presence = await getPresence();
      unlisten.push(await onPresence((p) => (presence = p)));
      unlisten.push(await onSettingsChanged((s) => (settings = s)));
      unlisten.push(await onOpenChat((c) => {
        if (c.group_id) selectGroup(c.group_id);
        else if (c.peer_id) selectPeer(c.peer_id);
      }));
      shares = await getShares();
      unlisten.push(await onShare(handleShare));
      unlisten.push(await onRecording((r) => (recordings = [...recordings.filter((x) => x.share_id !== r.share_id || x.files.join() !== r.files.join()), r])));
      unlisten.push(await onPeers((p) => (peers = p)));
      await refreshGroups();
      groupCalls = await getGroupCalls();
      unlisten.push(await onGroupCalls((c) => (groupCalls = c)));
      unlisten.push(await onGroup(() => refreshGroups()));
      unlisten.push(await onGroupMessage((m) => {
        if (m.outgoing || m.read) return;
        refreshGroups();
        if (!firstTime(`g/${m.group_id}/${m.id}`) || m.deleted) return;
        const muted = settings?.muted_chats.includes(m.group_id) && !(me && m.mentions.includes(me.id));
        if (!muted && !chatOnScreen(m.group_id)) playSound("message");
        const mention = !!me && m.mentions.includes(me.id);
        popUp("notify_groups", { group_id: m.group_id }, t(mention ? "app.mentionedIn" : "app.wroteIn", { name: nameOf(m.sender), group: groupName(m.group_id) ?? "" }),
          settings?.notify_preview ? m.text : mention ? t("app.mentioned") : t("app.newMessage"), false, mention);
      }));
      // New messages change unread counts.
      unlisten.push(await onMessage((m) => {
        if (m.outgoing || m.read) return;
        refreshPeers();
        if (!firstTime(`p/${m.peer_id}/${m.id}`) || m.deleted) return;
        if (!settings?.muted_chats.includes(m.peer_id) && !chatOnScreen(m.peer_id)) playSound("message");
        popUp("notify_messages", { peer_id: m.peer_id }, nameOf(m.peer_id), settings?.notify_preview ? m.text : t("app.newMessage"));
      }));
      // File offers count as unread until answered.
      unlisten.push(await onTransfer((tr) => {
        if (tr.outgoing || tr.rate !== 0) return;
        const key = `${tr.peer_id}/${tr.id}`;
        if (tr.status === "offered" && !announcedOffers.has(key)) {
          announcedOffers.add(key);
          popUp("notify_files", tr.group_id ? { group_id: tr.group_id } : { peer_id: tr.peer_id },
            tr.group_id ? t("app.wroteIn", { name: nameOf(tr.peer_id), group: groupName(tr.group_id) ?? "" }) : nameOf(tr.peer_id), t("app.wantsToSend", { file: tr.name, size: size(tr.size) }));
        }
        if (tr.group_id) refreshGroups();
        else refreshPeers();
      }));
    })();
    // Local IPs can change (Wi-Fi, cable); refresh them now and then.
    const ipTimer = setInterval(async () => (me = await getSelf()), 15000);
    return () => {
      unlisten.forEach((u) => u());
      clearInterval(ipTimer);
    };
  });
</script>

<svelte:window onkeydown={(e) => { if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") { e.preventDefault(); switcher = !switcher; } }} />

<div class="app" class:shaking>
  <aside>
    <header class="me">
      <button class="me-av" title={t("app.editProfile")} aria-label={t("app.editProfile")} onclick={() => (editingProfile = true)} disabled={!me}>
        {#if me}<Avatar id={me.id} size={40} />{/if}
      </button>
      <button class="me-text" onclick={() => (showStatus = !showStatus)} aria-expanded={showStatus} title={t("app.setStatus")}>
        <div class="me-name" dir="auto">{me?.name ?? "…"}</div>
        <div class="muted small me-status">
          <span class="sdot {settings?.invisible ? '' : presence?.presence ?? 'available'}"></span>
          {#if settings?.invisible}{t("presence.invisible")}{:else}{presenceLabel(presence?.presence ?? "available", presence?.activity ?? "")}{/if}{#if settings?.status_text}{" · "}<em dir="auto">{settings.status_text}</em>{:else if me}{" · "}{me.ips[0] ?? t("app.noNetwork")}{me.profile ? ` · ${me.profile}` : ""}{/if}
          <svg class="chev" viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2.5"><path d="M6 9l6 6 6-6" /></svg>
        </div>
      </button>
      <button class="icon" title={t("app.settings")} aria-label={t("app.settings")} class:active={showSettings}
        onclick={toggleSettings}>
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2">
          <circle cx="12" cy="12" r="3" />
          <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
        </svg>
      </button>
    </header>

    <div class="tabs" role="tablist" aria-label={t("app.chats")}>
      <button role="tab" class="tab" class:on={tab === "people"} aria-selected={tab === "people"} onclick={() => (tab = "people")}>
        {t("app.people")}
        {#if unreadPeople}<span class="tcount" aria-label={t("app.unreadChats", { n: unreadPeople })}>{unreadPeople}</span>{/if}
      </button>
      <button role="tab" class="tab" class:on={tab === "groups"} aria-selected={tab === "groups"} onclick={() => (tab = "groups")}>
        {t("app.groups")}
        {#if unreadGroups}<span class="tcount" aria-label={t("app.unreadChats", { n: unreadGroups })}>{unreadGroups}</span>{/if}
      </button>
    </div>

    <div class="search">
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7" /><path d="m20 20-3.5-3.5" /></svg>
      <input placeholder={tab === "groups" ? t("app.searchGroups") : t("app.searchPeople")} aria-label={tab === "groups" ? t("app.searchGroups") : t("app.searchPeople")}
        bind:value={filter} onkeydown={(e) => { if (e.key === "Escape" && filter) { e.stopPropagation(); filter = ""; } }} />
      {#if filter}
        <button class="clear" title={t("app.clear")} aria-label={t("app.clearSearch")} onclick={() => (filter = "")}>×</button>
      {:else}
        <button class="kbd" title={t("app.goToAny")} onclick={() => (switcher = true)}>Ctrl K</button>
      {/if}
    </div>

    {#if tab === "groups"}
    <div class="list-head">
      <span>{tn("app.groupCount", groups.length)}</span>
      <button class="link" onclick={() => (groupDialog = "new")}>{t("app.newGroup")}</button>
    </div>
    {#if groups.length}
      <ul class="peers groups">
        {#each shownGroups as g (g.id)}
          <li>
            <button class="peer" class:sel={g.id === selectedGroupId && !showSettings} class:off={!g.joined}
              onclick={() => selectGroup(g.id)}>
              <Avatar id={g.id} group />
              <div class="peer-text">
                <div class="peer-name" dir="auto">
                  {g.name}
                  {#if call?.group_id === g.id && call.status === "active"}<span class="live" title={t("app.inGroupCall")}>{t("app.inCallBadge")}</span>
                  {:else if calls.held?.group_id === g.id}<span class="live" title={t("app.onHold")}>{t("app.onHoldBadge")}</span>
                  {:else if groupCalls.some((c) => c.group_id === g.id)}<span class="live" title={t("app.callGoingOn")}>{t("app.callBadge")}</span>{/if}
                </div>
                <div class="muted small">{g.joined ? tn("app.peopleCount", g.members.length) : t("app.youLeft")}</div>
              </div>
              {#if g.unread}<span class="unread" aria-label={t("app.unread", { n: g.unread })}>{g.unread > 99 ? "99+" : g.unread}</span>{/if}
            </button>
          </li>
        {/each}
      </ul>
      {#if !shownGroups.length}<p class="muted small hint">{t("app.noGroupCalled", { q: filter.trim() })}</p>{/if}
    {:else}
      <p class="muted small hint">{t("app.makeGroup")}</p>
    {/if}

    {:else}
    <div class="list-head">
      <span>{t("app.people")} <span class="muted">· {t("app.online", { n: online })}</span></span>
      <button class="link" onclick={scanNow} disabled={scanning}>{scanning ? t("app.searching") : t("app.searchAgain")}</button>
    </div>

    <ul class="peers">
      {#each shown as p (p.id)}
        <li>
          <button class="peer" class:sel={p.id === selectedId && !showSettings} class:off={!p.online}
            onclick={() => selectPeer(p.id)}>
            <Avatar id={p.id} online={p.online} presence={p.presence} />
            <div class="peer-text">
              <div class="peer-name" dir="auto">{p.name}</div>
              <div class="muted small line2">
                {#if !p.online}{t("presence.offline")}
                {:else if p.activity}<span class="doing">{presenceLabel(p.presence, p.activity)}</span>{#if p.status} · <bdi>{p.status}</bdi>{/if}
                {:else if p.status}{p.presence ? `${presenceLabel(p.presence)} · ` : ""}<em dir="auto">{p.status}</em>
                {:else if p.presence}{presenceLabel(p.presence)} · {p.ip}
                {:else}{p.ip} · {osLabel(p.os)}{/if}
              </div>
            </div>
            {#if p.unread}<span class="unread" aria-label={t("app.unread", { n: p.unread })}>{p.unread > 99 ? "99+" : p.unread}</span>{/if}
          </button>
        </li>
      {/each}
    </ul>
    {#if peers.length && !shown.length}<p class="muted small hint">{t("app.noOneCalled", { q: filter.trim() })}</p>{/if}

    {#if peers.length === 0}
      <div class="empty">
        <div class="sonar"><Chick size={44} /></div>
        <p><strong>{t("app.looking")}</strong></p>
        <p class="muted small">
          {t("app.lookingHint1")}
          <button class="link inline" onclick={() => (showSettings = true)}>{t("app.settings")}</button>{t("app.lookingHint2")}
        </p>
      </div>
    {/if}
    {/if}
  </aside>

  <main bind:this={mainEl}>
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
        <SettingsPanel bind:this={settingsPanel} {me} onSaved={profileSaved} onEditProfile={() => (editingProfile = true)} />
      {:else if selectedGroup}
        <GroupChat group={selectedGroup} {peers} {me} muted={settings?.muted_chats.includes(selectedGroup.id) ?? false} onToggleMute={() => toggleMute(selectedGroup.id)} {call} held={calls.held} sharing={shares.some((s) => s.outgoing)} groupCall={groupCalls.find((c) => c.group_id === selectedGroup.id) ?? null}
          onAddPeople={() => (groupDialog = selectedGroup)} onChange={refreshGroups} />
      {:else if selected}
        <Chat peer={selected} {me} muted={settings?.muted_chats.includes(selected.id) ?? false} onToggleMute={() => toggleMute(selected.id)} canCall={!(calls.active && calls.held)} sharing={shares.some((s) => s.outgoing)} onChange={refreshPeers} />
      {:else}
        <div class="placeholder muted">
          <Chick size={72} />
          {peers.length ? t("app.pickSomeone") : t("app.willAppear")}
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
  {#if showStatus && settings}
    <StatusMenu {settings} {presence} onClose={() => (showStatus = false)} onError={showToast}
      onSaved={(s) => (settings = s)} />
  {/if}
  {#if editingProfile && me}
    <ProfileDialog {me} onClose={() => (editingProfile = false)} onSaved={async () => { editingProfile = false; await profileSaved(); }} />
  {/if}
  {#if me && settings && !settings.onboarded}
    <Welcome {me} {settings} onDone={profileSaved} />
  {/if}
  {#if switcher}
    <QuickSwitcher {peers} {groups} onClose={() => (switcher = false)}
      onPick={(kind, id) => { switcher = false; if (kind === "peer") selectPeer(id); else selectGroup(id); }} />
  {/if}
  {#if toast}
    <div class="toast" role="status">{toast}</div>
  {/if}
</div>

<style>
  /* Light: three warm surfaces, so the sidebar, the chat and its header/composer read as separate areas. */
  :global(:root) {
    --bg: #f3ebdd;       /* chat area */
    --side: #fbf7f0;     /* sidebar */
    --panel: #ffffff;    /* header, composer, dialogs, incoming bubbles */
    --raised: #f1e8d8;   /* hover */
    --line: #e7dcc8;
    --text: #2a2118;
    --muted: #7d705f;
    --accent: #f2a900;
    --accent-strong: #966000;  /* accent as text on light surfaces */
    --accent-soft: #fdeec4;
    --on-accent: #2a2118;      /* text on an accent fill */
    --ok: #1f9d55;
    --err: #c62f2f;
    --shadow-1: 0 1px 2px rgba(90, 60, 10, 0.08), 0 1px 6px rgba(90, 60, 10, 0.06);
    --shadow-2: 0 6px 24px rgba(90, 60, 10, 0.14);
    --pattern: url("data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%22160%22 height=%22160%22 viewBox=%220 0 160 160%22 fill=%22none%22 stroke=%22%23e9dcc4%22 stroke-width=%222%22 stroke-linecap=%22round%22%3E %3Cg fill=%22%23e9dcc4%22 stroke=%22none%22%3E%3Ccircle cx=%2212%22 cy=%2214%22 r=%222%22/%3E%3Ccircle cx=%2292%22 cy=%2230%22 r=%221.6%22/%3E%3Ccircle cx=%22140%22 cy=%2288%22 r=%222%22/%3E%3Ccircle cx=%2256%22 cy=%22104%22 r=%221.6%22/%3E%3Ccircle cx=%22110%22 cy=%22146%22 r=%222%22/%3E%3Ccircle cx=%2220%22 cy=%22140%22 r=%221.4%22/%3E%3C/g%3E %3Cpath d=%22M36 44a8 8 0 0 1 0 12M42 40a14 14 0 0 1 0 20M48 36a20 20 0 0 1 0 28%22/%3E %3Cpath d=%22M118 60v8M118 68l-5 6M118 68l5 6M118 68v8%22/%3E %3Cpath d=%22M76 128a8 8 0 0 0 0-12M70 132a14 14 0 0 0 0-20%22/%3E %3Cpath d=%22M136 18l3 3m0-3l-3 3%22/%3E%3Cpath d=%22M14 88l3 3m0-3l-3 3%22/%3E %3C/svg%3E");
    font-family: "Nunito Variable", "Varela Round", system-ui, -apple-system, "Segoe UI", Ubuntu, sans-serif;
    font-size: 14px;
    color: var(--text);
    background: var(--bg);
  }
  /* Dark ("system" is resolved to light/dark in the script). */
  :global(:root[data-scheme="dark"]) {
    --bg: #15120e;
    --side: #1e1a15;
    --panel: #29241d;
    --raised: #332d25;
    --line: #3b342a;
    --text: #f1ebe1;
    --muted: #a5998a;
    --accent: #ffc23d;
    --accent-strong: #ffc23d;
    --accent-soft: #3d3015;
    --on-accent: #2a2118;
    --ok: #3cc47c;
    --err: #f07070;
    --shadow-1: 0 1px 2px rgba(0, 0, 0, 0.3), 0 1px 6px rgba(0, 0, 0, 0.2);
    --shadow-2: 0 6px 24px rgba(0, 0, 0, 0.45);
    --pattern: url("data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%22160%22 height=%22160%22 viewBox=%220 0 160 160%22 fill=%22none%22 stroke=%22%23221d17%22 stroke-width=%222%22 stroke-linecap=%22round%22%3E %3Cg fill=%22%23221d17%22 stroke=%22none%22%3E%3Ccircle cx=%2212%22 cy=%2214%22 r=%222%22/%3E%3Ccircle cx=%2292%22 cy=%2230%22 r=%221.6%22/%3E%3Ccircle cx=%22140%22 cy=%2288%22 r=%222%22/%3E%3Ccircle cx=%2256%22 cy=%22104%22 r=%221.6%22/%3E%3Ccircle cx=%22110%22 cy=%22146%22 r=%222%22/%3E%3Ccircle cx=%2220%22 cy=%22140%22 r=%221.4%22/%3E%3C/g%3E %3Cpath d=%22M36 44a8 8 0 0 1 0 12M42 40a14 14 0 0 1 0 20M48 36a20 20 0 0 1 0 28%22/%3E %3Cpath d=%22M118 60v8M118 68l-5 6M118 68l5 6M118 68v8%22/%3E %3Cpath d=%22M76 128a8 8 0 0 0 0-12M70 132a14 14 0 0 0 0-20%22/%3E %3Cpath d=%22M136 18l3 3m0-3l-3 3%22/%3E%3Cpath d=%22M14 88l3 3m0-3l-3 3%22/%3E %3C/svg%3E");
    color-scheme: dark;
  }
  /* My color as the accent: --accent, --accent-strong and --on-accent are set by the script. */
  :global(:root[data-accent="user"]) {
    --accent-soft: color-mix(in srgb, var(--accent) 16%, var(--panel));
  }
  :global(:root[data-accent="user"][data-scheme="dark"]) {
    --accent-soft: color-mix(in srgb, var(--accent) 22%, var(--panel));
  }
  :global(body) { margin: 0; }
  :global(*) { box-sizing: border-box; }
  :global(.muted) { color: var(--muted); }
  /* Icons that point along the reading direction (reply arrows) turn around right to left. */
  :global([dir="rtl"] .flip-rtl) { transform: scaleX(-1); }
  :global(.small) { font-size: 12px; }
  :global(.mono) { font-family: ui-monospace, "Cascadia Mono", "DejaVu Sans Mono", monospace; font-size: 12.5px; }
  :global(button) { font: inherit; color: inherit; cursor: pointer; }
  :global(button:disabled) { cursor: default; }
  :global(input), :global(textarea) {
    font: inherit; color: var(--text); background: var(--panel); border: 1px solid var(--line);
    border-radius: 10px; padding: 8px 10px;
  }
  :global(input:focus), :global(textarea:focus), :global(button:focus-visible) { outline: 2px solid var(--accent); outline-offset: 1px; }
  :global(.primary) {
    padding: 8px 16px; border-radius: 999px; border: 1px solid var(--accent);
    background: var(--accent); color: var(--on-accent); font-weight: 700;
    box-shadow: 0 2px 0 color-mix(in srgb, var(--accent) 60%, black); transition: transform 0.08s;
  }
  :global(.primary:active:not(:disabled)) { transform: translateY(1px); box-shadow: none; }
  :global(.primary:disabled) { opacity: 0.7; }
  :global(.ghost) { padding: 6px 14px; border-radius: 999px; border: 1px solid var(--line); background: var(--panel); }
  :global(.ghost.active) { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-strong); }
  :global(.link) { border: 0; background: none; color: var(--accent-strong); padding: 0; font-size: 12.5px; }
  :global(.link:disabled) { color: var(--muted); }
  :global(h2) { margin: 0 0 4px; font-size: 21px; font-weight: 800; }
  :global(h3) { margin: 0 0 10px; font-size: 14px; }
  :global(dl) { display: grid; grid-template-columns: 140px 1fr; gap: 8px 16px; margin: 20px 0; }
  :global(dt) { color: var(--muted); }
  :global(dd) { margin: 0; word-break: break-all; }
  :global(.dot) {
    position: absolute; inset-inline-end: -1px; bottom: -1px; width: 11px; height: 11px; border-radius: 50%;
    background: var(--muted); border: 2px solid var(--panel);
  }
  :global(.dot.on) { background: var(--ok); }
  /* Bars keep their size (see fitWindow); :where keeps these weaker than each component's own styles. */
  :global(:where(.fixbar)) { flex-wrap: nowrap; }
  :global(:where(.fixbar) > :where(:not(.grow))) { flex-shrink: 0; white-space: nowrap; }
  :global(:where(.fixbar) > :where(.grow)) { flex: 1 1 0; min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  :global(:where(.fixbar) > :where(.grow) :where(*)) { white-space: nowrap; }
  :global(:where(.fixbar) > :where(.grow) :where(div)) { overflow: hidden; text-overflow: ellipsis; min-width: 0; }

  .app { display: grid; grid-template-columns: 300px 1fr; height: 100vh; }
  .app.shaking { animation: shake 0.6s; }
  @keyframes shake {
    15% { transform: translateX(-9px) rotate(-0.4deg); } 30% { transform: translateX(8px) rotate(0.4deg); }
    45% { transform: translateX(-6px); } 60% { transform: translateX(5px); } 75% { transform: translateX(-2px); }
  }
  @media (prefers-reduced-motion: reduce) { .app.shaking { animation: none; } }
  .app { background: var(--side); }
  aside { background: var(--side); display: flex; flex-direction: column; min-height: 0; }
  /* The chat side is a card set into the sidebar's color: the two areas read apart in both themes. */
  main {
    display: flex; flex-direction: column; min-height: 0; min-width: 0; background: var(--bg);
    margin-top: 8px; border-start-start-radius: 18px; overflow: hidden;
    box-shadow: inset 0 0 0 1px var(--line), var(--shadow-1);
  }
  .content { flex: 1; min-height: 0; overflow: auto; }
  .toast {
    position: fixed; bottom: 20px; left: 50%; transform: translateX(-50%); z-index: 60;
    background: var(--text); color: var(--panel); padding: 10px 16px; border-radius: 10px;
    box-shadow: 0 8px 30px rgba(0, 0, 0, 0.25); max-width: 80vw;
  }

  .me { display: flex; align-items: center; gap: 10px; padding: 14px; margin: 8px 8px 0; border-radius: 14px; background: var(--panel); box-shadow: var(--shadow-1); }
  .me-text { flex: 1; min-width: 0; border: 0; background: none; padding: 4px 6px; margin: -4px -6px; border-radius: 8px; text-align: start; }
  .me-text:hover { background: var(--raised); }
  .me-status { display: flex; align-items: center; gap: 5px; white-space: nowrap; overflow: hidden; }
  .me-status em { overflow: hidden; text-overflow: ellipsis; }
  .sdot { width: 8px; height: 8px; border-radius: 50%; background: var(--muted); flex: none; }
  .sdot.available { background: var(--ok); }
  .sdot.busy { background: var(--err); }
  .sdot.away { background: #e5a50a; }
  .chev { flex: none; opacity: 0.7; }
  .line2 { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .doing { color: var(--err); font-weight: 600; }
  .me-name { font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .me-av { border: 0; padding: 0; background: none; border-radius: 50%; display: grid; transition: transform 0.15s; }
  .me-av:hover { transform: scale(1.06); }
  .icon { border: 0; background: none; padding: 6px; border-radius: 6px; color: var(--muted); display: grid; }
  .icon:hover, .icon.active { background: var(--accent-soft); color: var(--accent-strong); }

  .list-head {
    display: flex; justify-content: space-between; align-items: center; padding: 16px 14px 6px;
    font-weight: 800; font-size: 11.5px; letter-spacing: 0.07em; text-transform: uppercase; color: var(--muted);
  }
  .list-head .link { text-transform: none; letter-spacing: 0; font-weight: 600; }
  .link.inline { font-size: inherit; }
  .search {
    display: flex; align-items: center; gap: 6px; margin: 8px 10px 0; padding-block: 0; padding-inline: 10px 6px; height: 32px;
    border-radius: 10px; background: var(--raised); color: var(--muted); border: 1px solid transparent;
  }
  .search:focus-within { border-color: var(--accent); background: var(--bg); }
  .search input { flex: 1; min-width: 0; border: 0; background: none; padding: 0; outline: none; font-size: 13px; box-shadow: none; }
  .search .kbd, .search .clear { flex: none; border: 0; background: none; color: var(--muted); cursor: pointer; }
  .search .kbd { font-size: 10.5px; font-weight: 700; padding: 2px 6px; border-radius: 6px; border: 1px solid var(--line); white-space: nowrap; }
  .search .kbd:hover, .search .clear:hover { color: var(--accent-strong); border-color: var(--accent); }
  .search .clear { font-size: 17px; line-height: 1; padding: 0 4px; }

  .peers { list-style: none; margin: 0; padding: 0 6px; overflow: auto; flex: 1; }
  .tabs { display: flex; gap: 4px; margin: 12px 10px 0; padding: 4px; border-radius: 12px; background: var(--raised); }
  .tab {
    flex: 1; display: flex; align-items: center; justify-content: center; gap: 6px; padding: 7px 8px;
    border: 0; border-radius: 9px; background: none; color: var(--muted); font-weight: 700;
    transition: background 0.12s, color 0.12s;
  }
  .tab:hover { color: var(--text); }
  .tab.on { background: var(--panel); color: var(--text); box-shadow: var(--shadow-1); }
  .tcount {
    min-width: 18px; height: 18px; padding: 0 5px; border-radius: 999px; background: var(--accent); color: var(--on-accent);
    font-size: 11px; font-weight: 800; display: grid; place-items: center;
  }
  .live { color: var(--ok); font-size: 11px; font-weight: 600; margin-inline-start: 4px; }
  .hint { margin: 0; padding: 0 14px 6px; }
  .peer {
    width: 100%; display: flex; align-items: center; gap: 10px; padding: 8px; border: 0;
    border-radius: 12px; background: none; text-align: start;
  }
  .peer:hover { background: var(--raised); }
  .peer.sel { background: var(--accent-soft); box-shadow: inset 3px 0 0 var(--accent); }
  :global([dir="rtl"]) .peer.sel { box-shadow: inset -3px 0 0 var(--accent); }
  .peer.off .peer-name { color: var(--muted); }
  .peer.off :global(.av) { opacity: 0.6; filter: saturate(0.5); }
  .peer-text { min-width: 0; flex: 1; }
  .peer-name { font-weight: 500; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .unread {
    min-width: 20px; height: 20px; padding: 0 6px; border-radius: 999px; background: var(--accent); color: var(--on-accent);
    font-size: 11px; font-weight: 700; display: grid; place-items: center;
  }

  .empty { padding: 20px 20px 28px; text-align: center; }
  .empty p { margin: 6px 0; }
  /* Looking for computers: the chick sends out sonar rings. */
  .sonar { position: relative; isolation: isolate; width: 44px; height: 44px; margin: 10px auto 16px; display: grid; color: var(--text); }
  .sonar::before, .sonar::after {
    content: ""; position: absolute; inset: 4px; border-radius: 50%; border: 2px solid #f2a900;
    animation: sonar 2.4s ease-out infinite; z-index: -1;
  }
  .sonar::after { animation-delay: 1.2s; }
  @keyframes sonar { 0% { transform: scale(0.8); opacity: 0.7; } 100% { transform: scale(2.4); opacity: 0; } }
  @media (prefers-reduced-motion: reduce) { .sonar::before, .sonar::after { animation: none; opacity: 0; } }

  .placeholder {
    height: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 14px;
    padding: 20px; text-align: center; color: var(--muted);
  }
  .placeholder :global(svg) { color: var(--text); }
</style>
