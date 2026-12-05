<script lang="ts">
  import { RINGTONES, playSound, previewRingtone, soundPrefs, type SoundKind } from "$lib/sounds";
  import { onMount } from "svelte";
  import { ask, open, save as saveDialog } from "@tauri-apps/plugin-dialog";
  import {
    BITRATE_OPTIONS, backupIdentity, getSettings, getUpdate, installUpdate, listAudioDevices, loadUpdateFile, onUpdate, relayStatus, restoreIdentity, saveSettings,
    size, type AudioDevice, type RelayStats, type SelfInfo, type Settings, type UpdateInfo,
  } from "$lib/api";

  import Avatar from "$lib/Avatar.svelte";
  import { LANGUAGES, errorText, t, tn, type Key } from "$lib/i18n/index.svelte";

  let { me, onSaved, onEditProfile }: { me: SelfInfo | null; onSaved: () => void; onEditProfile: () => void } = $props();

  let form = $state({ language: "system", theme: "system" as Settings["theme"], accent: true, pictures: true, pattern: true, ranges: "", manual: "", ttl: 1, downloads: "", recordings: "", input: "", output: "", processing: true, bitrate: 0, relay: false,
    autoAway: true, awayMinutes: 10, autoActivity: true,
    notifications: true, nMessages: true, nGroups: true, nFiles: true, nCalls: true, nPreview: true, flash: true, tray: true, closeToTray: false,
    receipts: true, typing: true, autoImages: true, imagesMb: 10, inlineImages: true, reactions: true,
    sounds: true, volume: 70, sMessage: true, sSent: false, ringtone: "chirp" as Settings["ringtone"], sCalls: true, sPeep: true,
    acceptPeeps: true, shake: true, nPeeps: true });
  let relay = $state<RelayStats | null>(null);
  let inputs = $state<AudioDevice[]>([]);
  let outputs = $state<AudioDevice[]>([]);
  let error = $state("");
  let saving = $state(false);
  let saved = $state(false);
  /** The form as last loaded or applied: what "unapplied changes" compares against. */
  let base = $state<typeof form | null>(null);

  type SectionId = "profile" | "display" | "notifications" | "chat" | "sounds" | "calls" | "screen" | "status" | "network" | "about";
  type FormKey = keyof typeof form;
  const SECTION_LIST: { id: SectionId; label: Key; hint: Key; icon: string; keys: FormKey[] }[] = [
    { id: "profile", label: "set.profile", hint: "set.profileHint", icon: "M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM4 21a8 8 0 0 1 16 0", keys: [] },
    { id: "display", label: "set.display", hint: "set.displayHint", icon: "M3 5h18v12H3zM8 21h8M12 17v4", keys: ["language", "theme", "accent", "pictures", "pattern"] },
    { id: "notifications", label: "set.notifications", hint: "set.notificationsHint", icon: "M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9M10 21h4",
      keys: ["notifications", "nMessages", "nGroups", "nFiles", "nCalls", "nPeeps", "nPreview", "flash", "tray", "closeToTray"] },
    { id: "chat", label: "set.chat", hint: "set.chatHint", icon: "M21 12a8 8 0 0 1-11.6 7.1L3 21l1.9-6.4A8 8 0 1 1 21 12z",
      keys: ["receipts", "typing", "autoImages", "imagesMb", "inlineImages", "reactions", "acceptPeeps", "shake", "downloads"] },
    { id: "sounds", label: "set.sounds", hint: "set.soundsHint", icon: "M11 5L6 9H2v6h4l5 4zM15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14",
      keys: ["sounds", "volume", "sMessage", "sSent", "sCalls", "sPeep", "ringtone"] },
    { id: "calls", label: "set.calls", hint: "set.callsHint", icon: "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM19 10v2a7 7 0 0 1-14 0v-2M12 19v3",
      keys: ["input", "output", "processing"] },
    { id: "screen", label: "set.screen", hint: "set.screenHint", icon: "M2 4h20v13H2zM12 17v4M8 21h8M9 10l3-3 3 3M12 7v6", keys: ["bitrate", "recordings"] },
    { id: "status", label: "set.status", hint: "set.statusHint", icon: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM12 6v6l4 2", keys: ["autoAway", "awayMinutes", "autoActivity"] },
    { id: "network", label: "set.network", hint: "set.networkHint", icon: "M5 12.5a10 10 0 0 1 14 0M8.5 16a5 5 0 0 1 7 0M2 9a15 15 0 0 1 20 0M12 20h.01",
      keys: ["ranges", "manual", "relay", "ttl"] },
    { id: "about", label: "set.about", hint: "set.aboutHint", icon: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM12 16v-4M12 8h.01", keys: [] },
  ];
  /** The sections in the UI language. */
  const SECTIONS = $derived(SECTION_LIST.map((x) => ({ ...x, label: t(x.label), hint: t(x.hint) })));
  const stored = localStorage.getItem("peeps.settings.section");
  let section = $state<SectionId>(SECTION_LIST.some((x) => x.id === stored) ? (stored as SectionId) : "profile");
  $effect(() => localStorage.setItem("peeps.settings.section", section));
  const current = $derived(SECTIONS.find((x) => x.id === section)!);

  const changed = (k: FormKey) => base !== null && String(form[k] ?? "") !== String(base[k] ?? "");
  /** Sections with changes not applied yet (a dot on their tile). */
  const dirtySections = $derived(new Set(SECTIONS.filter((x) => x.keys.some(changed)).map((x) => x.id)));
  const dirty = $derived(dirtySections.size > 0);

  function revert() {
    if (base) form = { ...base };
    error = "";
  }

  // Leaving Settings with unapplied changes: ask, like a game's options screen.
  let leaving = $state<((ok: boolean) => void) | null>(null);
  /** Resolves true when it's fine to leave (nothing changed, or applied, or discarded). */
  export function confirmLeave(): Promise<boolean> {
    if (!dirty) return Promise.resolve(true);
    return new Promise((resolve) => (leaving = resolve));
  }
  async function leaveWith(choice: "apply" | "discard" | "stay") {
    const done = leaving;
    leaving = null;
    if (choice === "apply") {
      const ok = await apply();
      done?.(ok);
    } else if (choice === "discard") {
      revert();
      done?.(true);
    } else done?.(false);
  }

  function fill(s: Settings) {
    form = {
      language: s.language,
      theme: s.theme,
      accent: s.accent_from_color,
      pictures: s.show_pictures,
      pattern: s.chat_pattern,
      ranges: s.scan_ranges.join("\n"),
      manual: s.manual_peers.join("\n"),
      ttl: s.multicast_ttl,
      downloads: s.download_dir,
      recordings: s.recordings_dir,
      input: s.input_device,
      output: s.output_device,
      processing: s.voice_processing,
      autoAway: s.auto_away,
      awayMinutes: s.away_minutes,
      autoActivity: s.auto_activity,
      notifications: s.notifications,
      nMessages: s.notify_messages,
      nGroups: s.notify_groups,
      nFiles: s.notify_files,
      nCalls: s.notify_calls,
      nPreview: s.notify_preview,
      flash: s.flash_taskbar,
      tray: s.tray,
      closeToTray: s.close_to_tray,
      receipts: s.send_receipts,
      typing: s.send_typing,
      autoImages: s.auto_accept_images,
      imagesMb: s.auto_images_mb,
      inlineImages: s.inline_images,
      reactions: s.show_reactions,
      sounds: s.sounds,
      volume: s.sound_volume,
      sMessage: s.sound_message,
      sSent: s.sound_sent,
      ringtone: s.ringtone,
      sCalls: s.sound_calls,
      sPeep: s.sound_peep,
      acceptPeeps: s.accept_peeps,
      shake: s.shake_on_peep,
      nPeeps: s.notify_peeps,
      bitrate: s.screen_bitrate_kbps,
      relay: s.relay,
    };
    base = { ...form };
  }

  const soundRows: { key: "sMessage" | "sSent" | "sCalls" | "sPeep"; label: Key; sound: SoundKind }[] = [
    { key: "sMessage", label: "set.sndMessage", sound: "message" },
    { key: "sSent", label: "set.sndSent", sound: "sent" },
    { key: "sCalls", label: "set.sndJoin", sound: "join" },
    { key: "sPeep", label: "set.sndPeep", sound: "peep" },
  ];
  function preview(k: SoundKind) {
    soundPrefs.volume = form.volume / 100;
    playSound(k, true);
    if (k === "join") setTimeout(() => playSound("leave", true), 500);
  }

  const lines = (text: string) => text.split("\n").map((l) => l.trim()).filter(Boolean);

  /** Apply the form; false if the settings were refused (the error shows in the bar). */
  async function apply(): Promise<boolean> {
    if (saving) return false;
    saving = true;
    error = "";
    saved = false;
    try {
      // Re-read first: the profile may have changed since this form was filled.
      const cur = await getSettings();
      fill(await saveSettings({
        ...cur,
        language: form.language,
        theme: form.theme,
        accent_from_color: form.accent,
        show_pictures: form.pictures,
        chat_pattern: form.pattern,
        scan_ranges: lines(form.ranges),
        manual_peers: lines(form.manual),
        multicast_ttl: Number(form.ttl) || 1,
        download_dir: form.downloads,
        recordings_dir: form.recordings,
        input_device: form.input,
        output_device: form.output,
        voice_processing: form.processing,
        auto_away: form.autoAway,
        away_minutes: Number(form.awayMinutes) || 10,
        auto_activity: form.autoActivity,
        notifications: form.notifications,
        notify_messages: form.nMessages,
        notify_groups: form.nGroups,
        notify_files: form.nFiles,
        notify_calls: form.nCalls,
        notify_preview: form.nPreview,
        flash_taskbar: form.flash,
        tray: form.tray,
        close_to_tray: form.closeToTray,
        send_receipts: form.receipts,
        send_typing: form.typing,
        auto_accept_images: form.autoImages,
        auto_images_mb: Number(form.imagesMb) || 10,
        inline_images: form.inlineImages,
        show_reactions: form.reactions,
        sounds: form.sounds,
        sound_volume: Number(form.volume),
        sound_message: form.sMessage,
        sound_sent: form.sSent,
        ringtone: form.ringtone,
        sound_calls: form.sCalls,
        sound_peep: form.sPeep,
        accept_peeps: form.acceptPeeps,
        shake_on_peep: form.shake,
        notify_peeps: form.nPeeps,
        screen_bitrate_kbps: Number(form.bitrate),
        relay: form.relay,
      }));
      relay = await relayStatus();
      onSaved();
      saved = true;
      setTimeout(() => (saved = false), 2500);
      return true;
    } catch (err) {
      error = errorText(err);
      return false;
    } finally {
      saving = false;
    }
  }

  let upd = $state<UpdateInfo | null>(null);
  let updNote = $state("");
  let updError = $state("");

  async function loadUpdate() {
    updNote = updError = "";
    const path = await open({ title: t("set.chooseInstaller"), filters: [{ name: t("set.installer"), extensions: ["exe"] }] });
    if (typeof path !== "string") return;
    try {
      upd = await loadUpdateFile(path);
      updNote = t("set.updateReady", { v: upd.held ?? "" });
    } catch (e) {
      updError = errorText(e);
    }
  }

  async function install() {
    updError = "";
    try {
      await installUpdate();
    } catch (e) {
      updError = errorText(e);
    }
  }

  let idNote = $state("");
  let idError = $state("");

  async function backUp() {
    idNote = idError = "";
    const path = await saveDialog({
      title: t("set.backupTitle"),
      defaultPath: t("set.backupFile", { name: me?.name || t("set.thisComputer") }),
      filters: [{ name: t("set.identityFile"), extensions: ["json"] }],
    });
    if (!path) return;
    try {
      await backupIdentity(path);
      idNote = t("set.backupSaved");
    } catch (e) {
      idError = errorText(e);
    }
  }

  async function restore() {
    idNote = idError = "";
    const path = await open({ title: t("set.restoreTitle"), filters: [{ name: t("set.identityFile"), extensions: ["json"] }] });
    if (typeof path !== "string") return;
    const ok = await ask(t("set.restoreConfirm"), {
      title: t("set.restoreIdentity"), kind: "warning", okLabel: t("set.continue"), cancelLabel: t("common.cancel"),
    });
    if (!ok) return;
    try {
      await restoreIdentity(path);
    } catch (e) {
      idError = errorText(e);
    }
  }

  async function chooseFolder() {
    const dir = await open({ directory: true, title: t("set.receivedFolder"), defaultPath: me?.download_dir });
    if (typeof dir === "string") form.downloads = dir;
  }

  async function chooseRecordingsFolder() {
    const dir = await open({ directory: true, title: t("set.recordingsFolder"), defaultPath: me?.recordings_dir });
    if (typeof dir === "string") form.recordings = dir;
  }

  onMount(() => {
    let off: (() => void) | undefined;
    (async () => {
      fill(await getSettings());
      relay = await relayStatus();
      upd = await getUpdate();
      off = await onUpdate((u) => (upd = u));
      const d = await listAudioDevices();
      inputs = d.inputs.filter((x) => !x.default);
      outputs = d.outputs.filter((x) => !x.default);
    })();
    // Keep the relay's numbers current while Settings is open.
    const timer = setInterval(async () => {
      if (form.relay) relay = await relayStatus();
    }, 3000);
    return () => {
      off?.();
      clearInterval(timer);
    };
  });
</script>

<svelte:window onkeydown={(e) => {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") { e.preventDefault(); if (dirty) apply(); }
  else if (e.key === "Escape" && leaving) leaveWith("stay");
}} />

<div class="settings">
  <nav class="menu" aria-label={t("set.sections")}>
    <h2>{t("set.title")}</h2>
    {#each SECTIONS as x (x.id)}
      <button type="button" class="tile" class:on={section === x.id} aria-current={section === x.id ? "page" : undefined} onclick={() => (section = x.id)}>
        <span class="ico"><svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d={x.icon} /></svg></span>
        <span class="tl">{x.label}</span>
        {#if dirtySections.has(x.id)}<span class="mark" title={t("set.notApplied")} aria-label={t("set.notApplied")}></span>{/if}
      </button>
    {/each}
  </nav>

  <form class="pane" onsubmit={(e) => { e.preventDefault(); apply(); }}>
    <div class="scroll">
      <header class="head">
        <span class="bigico"><svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d={current.icon} /></svg></span>
        <div><h2>{current.label}</h2><p class="muted small sub-title">{current.hint}</p></div>
      </header>
      <div class="body">
      {#if section === "profile"}
        {#if me}
          <div class="profile">
            <Avatar id={me.id} size={52} />
            <div class="profile-text">
              <strong dir="auto">{me.name}</strong>
              <small class="muted">{t("set.profileNote")}</small>
            </div>
            <button type="button" class="ghost" onclick={onEditProfile}>{t("set.editProfile")}</button>
          </div>
        {/if}
      {:else if section === "display"}
        <div class="group">
          <label>
            <span>{t("set.language")}</span>
            <select bind:value={form.language}>
              <option value="system">{t("set.sameAsSystem")}</option>
              {#each LANGUAGES as l (l.code)}<option value={l.code} lang={l.code} dir={l.dir}>{l.name}</option>{/each}
            </select>
          </label>
          <label>
            <span>{t("set.theme")}</span>
            <select bind:value={form.theme}>
              <option value="system">{t("set.sameAsSystem")}</option>
              <option value="light">{t("set.light")}</option>
              <option value="dark">{t("set.dark")}</option>
            </select>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.accent} />
            <span>{t("set.useMyColor")}</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.pictures} />
            <span>{t("set.showPhotos")}</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.pattern} />
            <span>{t("set.pattern")}</span>
          </label>
        </div>
      {:else if section === "notifications"}
        <div class="group">
          <label class="check">
            <input type="checkbox" bind:checked={form.notifications} />
            <span>{t("set.popups")}</span>
          </label>
          <div class="sub" class:off={!form.notifications}>
            <label class="check"><input type="checkbox" bind:checked={form.nMessages} disabled={!form.notifications} /><span>{t("set.nMessages")}</span></label>
            <label class="check"><input type="checkbox" bind:checked={form.nGroups} disabled={!form.notifications} /><span>{t("set.nGroups")}</span></label>
            <label class="check"><input type="checkbox" bind:checked={form.nFiles} disabled={!form.notifications} /><span>{t("set.nFiles")}</span></label>
            <label class="check"><input type="checkbox" bind:checked={form.nCalls} disabled={!form.notifications} /><span>{t("set.nCalls")}</span></label>
            <label class="check"><input type="checkbox" bind:checked={form.nPeeps} disabled={!form.notifications} /><span>{t("set.nPeeps")}</span></label>
            <label class="check"><input type="checkbox" bind:checked={form.nPreview} disabled={!form.notifications} /><span>{t("set.nPreview")}</span></label>
          </div>
          <label class="check">
            <input type="checkbox" bind:checked={form.flash} />
            <span>{t("set.flash")}</span>
          </label>
          <small class="muted">{t("set.nothingPops")}</small>
          <label class="check">
            <input type="checkbox" bind:checked={form.tray} />
            <span>{t("set.tray")}</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.closeToTray} disabled={!form.tray} />
            <span>{t("set.closeToTray")}</span>
          </label>
          <small class="muted">{t("set.trayNote")}</small>
        </div>
      {:else if section === "chat"}
        <div class="group">
          <label class="check">
            <input type="checkbox" bind:checked={form.receipts} />
            <span>{t("set.receipts")}</span>
          </label>
          <small class="muted">{t("set.receiptsNote")}</small>
          <label class="check">
            <input type="checkbox" bind:checked={form.typing} />
            <span>{t("set.typing")}</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.autoImages} />
            <span>{t("set.autoImages1")}
              <input class="mins" type="number" min="1" max="500" bind:value={form.imagesMb} disabled={!form.autoImages} aria-label={t("set.megabytes")} />
              {t("set.autoImages2")}</span>
          </label>
          <small class="muted">{t("set.autoImagesNote")}</small>
          <label class="check">
            <input type="checkbox" bind:checked={form.inlineImages} />
            <span>{t("set.inlineImages")}</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.reactions} />
            <span>{t("set.reactions")}</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.acceptPeeps} />
            <span>{t("set.acceptPeeps")}</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.shake} disabled={!form.acceptPeeps} />
            <span>{t("set.shake")}</span>
          </label>
          <small class="muted">{t("set.peepsNote")}</small>
        </div>
        <div class="field">
          <span>{t("set.receivedFiles")}</span>
          <div class="folder">
            <input bind:value={form.downloads} dir="auto" placeholder={me?.download_dir ?? ""} aria-label={t("set.receivedFolder")} />
            <button type="button" class="ghost" onclick={chooseFolder}>{t("set.choose")}</button>
          </div>
          <small class="muted">{t("set.leaveEmpty", { path: me?.download_dir ?? t("set.yourDownloads") })}</small>
        </div>
      {:else if section === "sounds"}
        <div class="group">
          <label class="check">
            <input type="checkbox" bind:checked={form.sounds} />
            <span>{t("set.playSounds")}</span>
          </label>
          <div class="sub" class:off={!form.sounds}>
            <label class="vol">
              <span>{t("set.volume")}</span>
              <input type="range" min="0" max="100" step="5" bind:value={form.volume} disabled={!form.sounds} aria-label={t("set.volume")}
                onchange={() => { soundPrefs.volume = form.volume / 100; playSound("message", true); }} />
              <span class="muted small">{form.volume}%</span>
            </label>
            {#each soundRows as r (r.key)}
              <div class="srow">
                <label class="check"><input type="checkbox" bind:checked={form[r.key]} disabled={!form.sounds} /><span>{t(r.label)}</span></label>
                <button type="button" class="ghost play" title={t("set.listen")} aria-label={t("set.listenTo", { name: t(r.label) })} onclick={() => preview(r.sound)}>▶</button>
              </div>
            {/each}
            <div class="srow">
              <label class="ring">
                <span>{t("set.ringtone")}</span>
                <select bind:value={form.ringtone} disabled={!form.sounds}>
                  {#each RINGTONES as r (r.id)}<option value={r.id}>{r.label}</option>{/each}
                </select>
              </label>
              <button type="button" class="ghost play" title={t("set.listen")} aria-label={t("set.listenRingtone")} disabled={form.ringtone === "none"}
                onclick={() => { soundPrefs.volume = form.volume / 100; previewRingtone(form.ringtone); }}>▶</button>
            </div>
          </div>
          <small class="muted">{t("set.soundsNote")}</small>
        </div>
      {:else if section === "calls"}
        <div class="group">
          <label>
            <span>{t("set.microphone")}</span>
            <select bind:value={form.input}>
              <option value="">{t("set.systemDefault")}</option>
              {#each inputs as d (d.id)}<option value={d.id}>{d.name}</option>{/each}
            </select>
          </label>
          <label>
            <span>{t("set.speakers")}</span>
            <select bind:value={form.output}>
              <option value="">{t("set.systemDefault")}</option>
              {#each outputs as d (d.id)}<option value={d.id}>{d.name}</option>{/each}
            </select>
          </label>
          <small class="muted">{t("set.devicesNote")}</small>
          <label class="check">
            <input type="checkbox" bind:checked={form.processing} />
            <span>{t("set.processing")}</span>
          </label>
        </div>
      {:else if section === "screen"}
        <div class="group">
          <label>
            <span>{t("set.bitrate")}</span>
            <select bind:value={form.bitrate}>
              {#each BITRATE_OPTIONS as o (o.kbps)}<option value={o.kbps}>{o.label}</option>{/each}
            </select>
          </label>
          <small class="muted">{t("set.bitrateNote")}</small>
          <div class="field">
            <span>{t("set.recordings")}</span>
            <div class="folder">
              <input bind:value={form.recordings} dir="auto" placeholder={me?.recordings_dir ?? ""} aria-label={t("set.recordingsFolder")} />
              <button type="button" class="ghost" onclick={chooseRecordingsFolder}>{t("set.choose")}</button>
            </div>
            <small class="muted">{t("set.recordingsNote", { path: me?.recordings_dir ?? t("set.yourVideos") })}</small>
          </div>
        </div>
      {:else if section === "status"}
        <div class="group">
          <label class="check">
            <input type="checkbox" bind:checked={form.autoAway} />
            <span>{t("set.autoAway1")}
              <input class="mins" type="number" min="1" max="240" bind:value={form.awayMinutes} disabled={!form.autoAway} aria-label={t("set.minutes")} />
              {t("set.autoAway2")}</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.autoActivity} />
            <span>{t("set.autoActivity")}</span>
          </label>
          <small class="muted">{t("set.statusNote")}</small>
        </div>
      {:else if section === "network"}
        <label>
          <span>{t("set.ranges")}</span>
          <textarea rows="4" dir="ltr" bind:value={form.ranges} placeholder={"10.0.2.0/24\n192.168.20.10-192.168.20.60"}></textarea>
          <small class="muted">{t("set.rangesNote")}</small>
        </label>
        <label>
          <span>{t("set.manual")}</span>
          <textarea rows="3" dir="ltr" bind:value={form.manual} placeholder={"10.0.5.20\nreception-pc\n10.0.6.4:45455"}></textarea>
          <small class="muted">{t("set.manualNote")}</small>
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={form.relay} />
          <span>{t("set.relay")}</span>
        </label>
        <small class="muted">
          {t("set.relayNote")}
          {#if relay}<br />{tn("set.relaying", relay.clients, { size: size(relay.bytes) })}{/if}
        </small>
        <label class="narrow">
          <span>{t("set.hops")}</span>
          <input type="number" min="1" max="32" bind:value={form.ttl} />
          <small class="muted">{t("set.hopsNote")}</small>
        </label>
      {:else if section === "about"}
        {#if me}
          <section class="about">
            <dl>
              <dt>{t("set.fingerprint")}</dt><dd class="mono" dir="ltr">{me.fingerprint}</dd>
              <dt>{t("set.deviceId")}</dt><dd class="mono" dir="ltr">{me.id}</dd>
              <dt>{t("set.addresses")}</dt><dd dir="auto">{me.ips.join(", ") || t("set.none")}</dd>
              <dt>{t("set.dataFolder")}</dt><dd dir="auto">{me.data_dir}</dd>
              <dt>{t("set.ports")}</dt><dd>{t("set.portsValue", { d: me.port, q: me.quic_port })}</dd>
            </dl>
            <h3>{t("set.updates")}</h3>
            <p class="muted small">
              {t("set.thisVersion", { v: upd?.current ?? "…" })}
              {#if upd?.held}{t("set.hasVersion", { v: upd.held })}{/if}
              {t("set.updatesNote1")} <code>Peeps_x.y.z_x64-setup.exe</code> {t("set.updatesNote2")} <code>.sig</code>
              {t("set.updatesNote3")}
            </p>
            <div class="idbuttons">
              <button type="button" class="ghost" onclick={loadUpdate}>{t("set.loadUpdate")}</button>
              {#if upd?.can_install}<button type="button" class="primary" onclick={install}>{t("set.installNow", { v: upd.held ?? "" })}</button>{/if}
            </div>
            {#if updNote}<p class="small ok">{updNote}</p>{/if}
            {#if updError}<p class="small error">{updError}</p>{/if}

            <h3>{t("set.identity")}</h3>
            <p class="muted small">{t("set.identityNote")}</p>
            <div class="idbuttons">
              <button type="button" class="ghost" onclick={backUp}>{t("set.backUp")}</button>
              <button type="button" class="ghost" onclick={restore}>{t("set.restore")}</button>
            </div>
            {#if idNote}<p class="small ok">{idNote}</p>{/if}
            {#if idError}<p class="small error">{idError}</p>{/if}
            <small class="muted">{t("set.firewallNote")}</small>
          </section>
        {/if}
      {/if}
      </div>
    </div>

    <footer class="bar" class:dirty>
      <span class="state small">
        {#if error}<span class="error">{error}</span>
        {:else if dirty}<span class="pending">●</span> {t("set.unapplied")}
        {:else if saved}<span class="ok">{t("set.applied")}</span>
        {:else}<span class="muted">{t("set.allApplied")}</span>{/if}
      </span>
      <button type="button" class="ghost" onclick={revert} disabled={!dirty || saving}>{t("set.revert")}</button>
      <button type="submit" class="primary apply" disabled={!dirty || saving} title={t("set.applyTitle")}>{saving ? t("set.applying") : t("set.apply")}</button>
    </footer>
  </form>
</div>

{#if leaving}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="backdrop" onclick={(e) => e.target === e.currentTarget && leaveWith("stay")}>
    <div class="dialog" role="alertdialog" aria-modal="true" aria-labelledby="leave-title">
      <h2 id="leave-title">{t("set.applyQ")}</h2>
      <p class="muted">{t("set.changedIn", { sections: SECTIONS.filter((x) => dirtySections.has(x.id)).map((x) => x.label).join(", ") })}</p>
      <footer>
        <button type="button" class="ghost" onclick={() => leaveWith("stay")}>{t("set.keepEditing")}</button>
        <button type="button" class="ghost" onclick={() => leaveWith("discard")}>{t("set.discard")}</button>
        <button type="button" class="primary" onclick={() => leaveWith("apply")}>{t("set.apply")}</button>
      </footer>
    </div>
  </div>
{/if}

<style>
  .sub { display: flex; flex-direction: column; gap: 8px; padding-inline-start: 26px; }
  .sub.off { opacity: 0.55; }
  input.mins { width: 64px; padding: 3px 6px; margin: 0 4px; }
  .profile { display: flex; align-items: center; gap: 14px; padding: 12px 14px; border: 1px solid var(--line); border-radius: 12px; }
  .profile-text { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  /* Game-style options screen: section tiles on the left, one section at a time, Apply always in reach. */
  .settings { height: 100%; display: grid; grid-template-columns: 220px 1fr; min-height: 0; }
  .menu { display: flex; flex-direction: column; gap: 4px; padding: 22px 12px; overflow: auto; border-inline-end: 1px solid var(--line); background: color-mix(in srgb, var(--panel) 45%, transparent); }
  .menu h2 { padding: 0 10px 10px; }
  .tile {
    display: flex; align-items: center; gap: 10px; padding: 8px 10px; border: 0; border-radius: 12px; background: none;
    text-align: start; font-weight: 600; color: var(--muted); transition: background 0.12s, color 0.12s, transform 0.12s;
  }
  .tile:hover { background: var(--raised); color: var(--text); transform: translateX(2px); }
  .tile.on { background: var(--accent-soft); color: var(--text); box-shadow: inset 3px 0 0 var(--accent); }
  :global([dir="rtl"]) .tile:hover { transform: translateX(-2px); }
  :global([dir="rtl"]) .tile.on { box-shadow: inset -3px 0 0 var(--accent); }
  .ico { width: 32px; height: 32px; flex: none; display: grid; place-items: center; border-radius: 10px; background: var(--panel); box-shadow: var(--shadow-1); }
  .tile.on .ico { background: var(--accent); color: var(--on-accent); }
  .tl { flex: 1; min-width: 0; }
  .mark { width: 8px; height: 8px; border-radius: 50%; background: var(--accent); box-shadow: 0 0 0 2px var(--panel); flex: none; }
  .pane { display: flex; flex-direction: column; min-height: 0; min-width: 0; }
  .scroll { flex: 1; min-height: 0; overflow: auto; padding: 26px 32px 30px; }
  .head { display: flex; align-items: center; gap: 14px; margin-bottom: 20px; }
  .head h2 { margin: 0; }
  .sub-title { margin: 2px 0 0; }
  .bigico { width: 46px; height: 46px; flex: none; display: grid; place-items: center; border-radius: 14px; background: var(--accent); color: var(--on-accent); box-shadow: var(--shadow-1); }
  .body { max-width: 600px; display: flex; flex-direction: column; gap: 18px; }
  .group { display: flex; flex-direction: column; gap: 12px; padding: 16px 18px; border-radius: 14px; background: var(--panel); border: 1px solid var(--line); }
  .bar {
    display: flex; align-items: center; justify-content: flex-end; gap: 10px; padding: 12px 24px;
    border-top: 1px solid var(--line); background: var(--panel);
  }
  .bar .state { flex: 1; min-width: 0; }
  .bar.dirty { background: color-mix(in srgb, var(--accent) 10%, var(--panel)); }
  .pending { color: var(--accent); }
  .apply { min-width: 110px; }
  .backdrop { position: fixed; inset: 0; z-index: 70; display: grid; place-items: center; padding: 20px; background: rgba(0, 0, 0, 0.35); }
  .dialog {
    width: min(440px, 100%); display: flex; flex-direction: column; gap: 12px;
    background: var(--panel); border: 1px solid var(--line); border-radius: 16px; padding: 22px 24px; box-shadow: 0 24px 80px rgba(0, 0, 0, 0.3);
  }
  .dialog p { margin: 0; }
  .dialog footer { display: flex; justify-content: flex-end; gap: 8px; margin-top: 6px; }
  label, .field { display: flex; flex-direction: column; gap: 6px; }
  label > span, .field > span { font-weight: 600; }
  .folder { display: flex; gap: 8px; }
  .idbuttons { display: flex; gap: 8px; margin-bottom: 10px; }
  .srow { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
  .play { padding: 2px 9px; font-size: 11px; }
  .vol, .ring { display: flex; flex-direction: row; align-items: center; gap: 10px; }
  .vol > span, .ring > span { font-weight: 500; }
  .vol input { flex: 1; max-width: 220px; }
  select { font: inherit; color: var(--text); background: var(--panel); border: 1px solid var(--line); border-radius: 8px; padding: 8px 10px; }
  label.check { flex-direction: row; align-items: center; gap: 8px; }
  label.check span { font-weight: 500; }
  .folder input { flex: 1; min-width: 0; }
  label.narrow input { width: 90px; }
  textarea { resize: vertical; font-family: ui-monospace, "Cascadia Mono", "DejaVu Sans Mono", monospace; font-size: 13px; }
  .ok { color: var(--ok); }
  .error { color: var(--err); margin: 0; }
  .about dl { margin: 0 0 22px; }
</style>
