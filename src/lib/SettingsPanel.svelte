<script lang="ts">
  import { RINGTONES, playSound, previewRingtone, soundPrefs, type SoundKind } from "$lib/sounds";
  import { onMount } from "svelte";
  import { ask, open, save as saveDialog } from "@tauri-apps/plugin-dialog";
  import {
    BITRATE_OPTIONS, backupIdentity, getSettings, getUpdate, installUpdate, listAudioDevices, loadUpdateFile, onUpdate, relayStatus, restoreIdentity, saveSettings,
    size, type AudioDevice, type RelayStats, type SelfInfo, type Settings, type UpdateInfo,
  } from "$lib/api";

  import Avatar from "$lib/Avatar.svelte";

  let { me, onSaved, onEditProfile }: { me: SelfInfo | null; onSaved: () => void; onEditProfile: () => void } = $props();

  let form = $state({ theme: "system" as Settings["theme"], accent: true, pictures: true, pattern: true, ranges: "", manual: "", ttl: 1, downloads: "", recordings: "", input: "", output: "", processing: true, bitrate: 0, relay: false,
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
  const SECTIONS: { id: SectionId; label: string; hint: string; icon: string; keys: FormKey[] }[] = [
    { id: "profile", label: "Profile", hint: "Your name, color and picture", icon: "M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM4 21a8 8 0 0 1 16 0", keys: [] },
    { id: "display", label: "Display", hint: "Theme, colors and pictures", icon: "M3 5h18v12H3zM8 21h8M12 17v4", keys: ["theme", "accent", "pictures", "pattern"] },
    { id: "notifications", label: "Notifications", hint: "Pop-ups, taskbar and tray", icon: "M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9M10 21h4",
      keys: ["notifications", "nMessages", "nGroups", "nFiles", "nCalls", "nPeeps", "nPreview", "flash", "tray", "closeToTray"] },
    { id: "chat", label: "Chat & files", hint: "Receipts, pictures, Peeps, received files", icon: "M21 12a8 8 0 0 1-11.6 7.1L3 21l1.9-6.4A8 8 0 1 1 21 12z",
      keys: ["receipts", "typing", "autoImages", "imagesMb", "inlineImages", "reactions", "acceptPeeps", "shake", "downloads"] },
    { id: "sounds", label: "Sounds", hint: "Volume, alerts and ringtone", icon: "M11 5L6 9H2v6h4l5 4zM15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14",
      keys: ["sounds", "volume", "sMessage", "sSent", "sCalls", "sPeep", "ringtone"] },
    { id: "calls", label: "Calls & audio", hint: "Microphone and speakers", icon: "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM19 10v2a7 7 0 0 1-14 0v-2M12 19v3",
      keys: ["input", "output", "processing"] },
    { id: "screen", label: "Screen sharing", hint: "Quality and recordings", icon: "M2 4h20v13H2zM12 17v4M8 21h8M9 10l3-3 3 3M12 7v6", keys: ["bitrate", "recordings"] },
    { id: "status", label: "Status", hint: "Away and activity", icon: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM12 6v6l4 2", keys: ["autoAway", "awayMinutes", "autoActivity"] },
    { id: "network", label: "Network", hint: "Finding computers, relay", icon: "M5 12.5a10 10 0 0 1 14 0M8.5 16a5 5 0 0 1 7 0M2 9a15 15 0 0 1 20 0M12 20h.01",
      keys: ["ranges", "manual", "relay", "ttl"] },
    { id: "about", label: "About", hint: "Version, updates, identity", icon: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM12 16v-4M12 8h.01", keys: [] },
  ];
  const stored = localStorage.getItem("peeps.settings.section");
  let section = $state<SectionId>(SECTIONS.some((x) => x.id === stored) ? (stored as SectionId) : "profile");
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

  const soundRows: { key: "sMessage" | "sSent" | "sCalls" | "sPeep"; label: string; sound: SoundKind }[] = [
    { key: "sMessage", label: "New message", sound: "message" },
    { key: "sSent", label: "Message sent", sound: "sent" },
    { key: "sCalls", label: "Someone joins or leaves my call", sound: "join" },
    { key: "sPeep", label: "Peep!", sound: "peep" },
  ];
  function preview(k: SoundKind) {
    soundPrefs.volume = form.volume / 100;
    playSound(k, true);
    if (k === "join") setTimeout(() => playSound("leave", true), 500);
  }

  const lines = (t: string) => t.split("\n").map((l) => l.trim()).filter(Boolean);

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
      error = String(err);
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
    const path = await open({ title: "Choose the new Peeps installer (its .sig file must be next to it)", filters: [{ name: "Installer", extensions: ["exe"] }] });
    if (typeof path !== "string") return;
    try {
      upd = await loadUpdateFile(path);
      updNote = `Version ${upd.held} checked and ready. Other computers running Peeps get it from this one automatically.`;
    } catch (e) {
      updError = String(e);
    }
  }

  async function install() {
    updError = "";
    try {
      await installUpdate();
    } catch (e) {
      updError = String(e);
    }
  }

  let idNote = $state("");
  let idError = $state("");

  async function backUp() {
    idNote = idError = "";
    const path = await saveDialog({
      title: "Back up this computer's identity",
      defaultPath: `Peeps identity - ${me?.name || "this computer"}.json`,
      filters: [{ name: "Peeps identity", extensions: ["json"] }],
    });
    if (!path) return;
    try {
      await backupIdentity(path);
      idNote = "Saved. Anyone with this file can appear as this computer, so keep it somewhere safe (not on a shared drive).";
    } catch (e) {
      idError = String(e);
    }
  }

  async function restore() {
    idNote = idError = "";
    const path = await open({ title: "Restore an identity backup", filters: [{ name: "Peeps identity", extensions: ["json"] }] });
    if (typeof path !== "string") return;
    const ok = await ask(
      "This computer will become the one in the backup: everyone will see it as that computer again. " +
        "Its groups and their recent messages come back from the other members; 1:1 chat history doesn't. " +
        "Don't run the same identity on two computers at once.\n\nPeeps restarts. Continue?",
      { title: "Restore identity", kind: "warning" },
    );
    if (!ok) return;
    try {
      await restoreIdentity(path);
    } catch (e) {
      idError = String(e);
    }
  }

  async function chooseFolder() {
    const dir = await open({ directory: true, title: "Folder for received files", defaultPath: me?.download_dir });
    if (typeof dir === "string") form.downloads = dir;
  }

  async function chooseRecordingsFolder() {
    const dir = await open({ directory: true, title: "Folder for recordings", defaultPath: me?.recordings_dir });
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
  <nav class="menu" aria-label="Settings sections">
    <h2>Settings</h2>
    {#each SECTIONS as x (x.id)}
      <button type="button" class="tile" class:on={section === x.id} aria-current={section === x.id ? "page" : undefined} onclick={() => (section = x.id)}>
        <span class="ico"><svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d={x.icon} /></svg></span>
        <span class="tl">{x.label}</span>
        {#if dirtySections.has(x.id)}<span class="mark" title="Changes not applied yet" aria-label="Changes not applied yet"></span>{/if}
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
              <strong>{me.name}</strong>
              <small class="muted">Your name, color and picture: others see you like this.</small>
            </div>
            <button type="button" class="ghost" onclick={onEditProfile}>Edit profile…</button>
          </div>
        {/if}
      {:else if section === "display"}
        <div class="group">
          <label>
            <span>Theme</span>
            <select bind:value={form.theme}>
              <option value="system">Same as the system</option>
              <option value="light">Light</option>
              <option value="dark">Dark</option>
            </select>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.accent} />
            <span>Use my color for buttons and highlights</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.pictures} />
            <span>Show other people's photos (off: their initials or built-in pictures instead)</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.pattern} />
            <span>Pattern behind the messages (off: a plain background)</span>
          </label>
        </div>
      {:else if section === "notifications"}
        <div class="group">
          <label class="check">
            <input type="checkbox" bind:checked={form.notifications} />
            <span>Show pop-up notifications</span>
          </label>
          <div class="sub" class:off={!form.notifications}>
            <label class="check"><input type="checkbox" bind:checked={form.nMessages} disabled={!form.notifications} /><span>Messages</span></label>
            <label class="check"><input type="checkbox" bind:checked={form.nGroups} disabled={!form.notifications} /><span>Group messages</span></label>
            <label class="check"><input type="checkbox" bind:checked={form.nFiles} disabled={!form.notifications} /><span>Files sent to you</span></label>
            <label class="check"><input type="checkbox" bind:checked={form.nCalls} disabled={!form.notifications} /><span>Incoming and missed calls</span></label>
            <label class="check"><input type="checkbox" bind:checked={form.nPeeps} disabled={!form.notifications} /><span>Peeps</span></label>
            <label class="check"><input type="checkbox" bind:checked={form.nPreview} disabled={!form.notifications} /><span>Show the message text (off: only who wrote)</span></label>
          </div>
          <label class="check">
            <input type="checkbox" bind:checked={form.flash} />
            <span>Flash the taskbar button when something arrives</span>
          </label>
          <small class="muted">Nothing pops up for the chat you're looking at, for chats you muted (the bell in the chat), or while you're Busy.</small>
          <label class="check">
            <input type="checkbox" bind:checked={form.tray} />
            <span>Icon in the system tray, with the number of unread messages</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.closeToTray} disabled={!form.tray} />
            <span>Closing the window keeps Peeps running in the tray</span>
          </label>
          <small class="muted">So you stay reachable after closing the window. Quit from the tray icon's menu. (On Linux, the tray needs the AppIndicator extension, which Ubuntu has.)</small>
        </div>
      {:else if section === "chat"}
        <div class="group">
          <label class="check">
            <input type="checkbox" bind:checked={form.receipts} />
            <span>Read receipts: let people see when I've read their messages</span>
          </label>
          <small class="muted">Off: they don't see it, and you don't see theirs either.</small>
          <label class="check">
            <input type="checkbox" bind:checked={form.typing} />
            <span>Let people see when I'm typing</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.autoImages} />
            <span>Accept pictures automatically, up to
              <input class="mins" type="number" min="1" max="500" bind:value={form.imagesMb} disabled={!form.autoImages} aria-label="Megabytes" />
              MB</span>
          </label>
          <small class="muted">Off: pictures are offered like any other file, and you choose Accept or Decline.</small>
          <label class="check">
            <input type="checkbox" bind:checked={form.inlineImages} />
            <span>Show pictures inside the chat</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.reactions} />
            <span>Show emoji reactions under messages</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.acceptPeeps} />
            <span>Let people Peep! me (a nudge with the 🐥 button in a chat)</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.shake} disabled={!form.acceptPeeps} />
            <span>Shake the window when someone peeps me</span>
          </label>
          <small class="muted">Off: their Peep is refused and they're told you switched Peeps off. Nobody can peep you more than once every 10 seconds.</small>
        </div>
        <div class="field">
          <span>Received files</span>
          <div class="folder">
            <input bind:value={form.downloads} placeholder={me?.download_dir ?? ""} aria-label="Folder for received files" />
            <button type="button" class="ghost" onclick={chooseFolder}>Choose…</button>
          </div>
          <small class="muted">Leave empty to use {me?.download_dir ?? "your Downloads folder"}.</small>
        </div>
      {:else if section === "sounds"}
        <div class="group">
          <label class="check">
            <input type="checkbox" bind:checked={form.sounds} />
            <span>Play sounds</span>
          </label>
          <div class="sub" class:off={!form.sounds}>
            <label class="vol">
              <span>Volume</span>
              <input type="range" min="0" max="100" step="5" bind:value={form.volume} disabled={!form.sounds} aria-label="Volume"
                onchange={() => { soundPrefs.volume = form.volume / 100; playSound("message", true); }} />
              <span class="muted small">{form.volume}%</span>
            </label>
            {#each soundRows as r (r.key)}
              <div class="srow">
                <label class="check"><input type="checkbox" bind:checked={form[r.key]} disabled={!form.sounds} /><span>{r.label}</span></label>
                <button type="button" class="ghost play" title="Listen" aria-label={`Listen: ${r.label}`} onclick={() => preview(r.sound)}>▶</button>
              </div>
            {/each}
            <div class="srow">
              <label class="ring">
                <span>Ringtone</span>
                <select bind:value={form.ringtone} disabled={!form.sounds}>
                  {#each RINGTONES as t (t.id)}<option value={t.id}>{t.label}</option>{/each}
                </select>
              </label>
              <button type="button" class="ghost play" title="Listen" aria-label="Listen to the ringtone" disabled={form.ringtone === "none"}
                onclick={() => { soundPrefs.volume = form.volume / 100; previewRingtone(form.ringtone); }}>▶</button>
            </div>
          </div>
          <small class="muted">Nothing plays while you're Busy. New-message sounds skip the chat you're looking at and muted chats.</small>
        </div>
      {:else if section === "calls"}
        <div class="group">
          <label>
            <span>Microphone</span>
            <select bind:value={form.input}>
              <option value="">System default</option>
              {#each inputs as d (d.id)}<option value={d.id}>{d.name}</option>{/each}
            </select>
          </label>
          <label>
            <span>Speakers</span>
            <select bind:value={form.output}>
              <option value="">System default</option>
              {#each outputs as d (d.id)}<option value={d.id}>{d.name}</option>{/each}
            </select>
          </label>
          <small class="muted">“System default” follows your computer's sound settings, which is usually what you want. Changes apply to the next call.</small>
          <label class="check">
            <input type="checkbox" bind:checked={form.processing} />
            <span>Echo cancellation and noise suppression</span>
          </label>
        </div>
      {:else if section === "screen"}
        <div class="group">
          <label>
            <span>Bitrate limit</span>
            <select bind:value={form.bitrate}>
              {#each BITRATE_OPTIONS as o (o.kbps)}<option value={o.kbps}>{o.label}</option>{/each}
            </select>
          </label>
          <small class="muted">For new shares; you can also change it on the sharing bar while sharing. Higher looks sharper in fast motion but uses more of the network, once per viewer.</small>
          <div class="field">
            <span>Recordings</span>
            <div class="folder">
              <input bind:value={form.recordings} placeholder={me?.recordings_dir ?? ""} aria-label="Folder for recordings" />
              <button type="button" class="ghost" onclick={chooseRecordingsFolder}>Choose…</button>
            </div>
            <small class="muted">Where recordings of your shares are saved. Leave empty to use {me?.recordings_dir ?? "your Videos folder"}.</small>
          </div>
        </div>
      {:else if section === "status"}
        <div class="group">
          <label class="check">
            <input type="checkbox" bind:checked={form.autoAway} />
            <span>Show me as Away after
              <input class="mins" type="number" min="1" max="240" bind:value={form.awayMinutes} disabled={!form.autoAway} aria-label="Minutes" />
              minutes without mouse or keyboard</span>
          </label>
          <label class="check">
            <input type="checkbox" bind:checked={form.autoActivity} />
            <span>Show “In a call” and “Presenting” to others automatically</span>
          </label>
          <small class="muted">Set Available, Busy, Away, Invisible or a status message by clicking your name at the top left (or from the tray icon). Busy: calls show without ringing and nothing pops up.</small>
        </div>
      {:else if section === "network"}
        <label>
          <span>IP ranges on other subnets</span>
          <textarea rows="4" bind:value={form.ranges} placeholder={"10.0.2.0/24\n192.168.20.10-192.168.20.60"}></textarea>
          <small class="muted">One per line. Peeps checks these addresses every 5 minutes. Ranges can be up to a /16 (65,536 addresses).</small>
        </label>
        <label>
          <span>Specific computers</span>
          <textarea rows="3" bind:value={form.manual} placeholder={"10.0.5.20\nreception-pc\n10.0.6.4:45455"}></textarea>
          <small class="muted">One per line: an IP address or computer name, optionally with a port. Checked every 10 seconds.</small>
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={form.relay} />
          <span>Relay between networks</span>
        </label>
        <small class="muted">
          Turn this on only on the one PC that all the separate networks (for example VLANs) can reach. Computers on
          different networks then talk through it; the others find it by themselves if it is on their network, or add it
          under “Specific computers”. Everything stays encrypted end to end; this PC only passes it on.
          {#if relay}<br />Relaying for {relay.clients} {relay.clients === 1 ? "computer" : "computers"}, {size(relay.bytes)} passed on so far.{/if}
        </small>
        <label class="narrow">
          <span>Multicast hops</span>
          <input type="number" min="1" max="32" bind:value={form.ttl} />
          <small class="muted">Leave at 1 unless your routers forward multicast between subnets.</small>
        </label>
      {:else if section === "about"}
        {#if me}
          <section class="about">
            <dl>
              <dt>Fingerprint</dt><dd class="mono">{me.fingerprint}</dd>
              <dt>Device ID</dt><dd class="mono">{me.id}</dd>
              <dt>Addresses</dt><dd>{me.ips.join(", ") || "None"}</dd>
              <dt>Data folder</dt><dd>{me.data_dir}</dd>
              <dt>Ports</dt><dd>UDP {me.port} (discovery), UDP {me.quic_port} (connections)</dd>
            </dl>
            <h3>Updates</h3>
            <p class="muted small">
              This is version {upd?.current ?? "…"}.
              {#if upd?.held}This computer has version {upd.held} and passes it on to the others.{/if}
              New versions spread between computers by themselves: load the new installer on one computer
              (download <code>Peeps_x.y.z_x64-setup.exe</code> and its <code>.sig</code> file from the release
              into the same folder), and the others get it within a minute. Only installers signed by the
              Peeps release key are accepted.
            </p>
            <div class="idbuttons">
              <button type="button" class="ghost" onclick={loadUpdate}>Load update file…</button>
              {#if upd?.can_install}<button type="button" class="primary" onclick={install}>Install {upd.held} now</button>{/if}
            </div>
            {#if updNote}<p class="small ok">{updNote}</p>{/if}
            {#if updError}<p class="small error">{updError}</p>{/if}

            <h3>Your identity</h3>
            <p class="muted small">
              Other computers know this one by its identity, not its name. Back it up so that after reinstalling
              (especially with “Delete the application data”) or moving to a new computer you can restore it, and
              everyone, including your groups, still recognizes you.
            </p>
            <div class="idbuttons">
              <button type="button" class="ghost" onclick={backUp}>Back up…</button>
              <button type="button" class="ghost" onclick={restore}>Restore from backup…</button>
            </div>
            {#if idNote}<p class="small ok">{idNote}</p>{/if}
            {#if idError}<p class="small error">{idError}</p>{/if}
            <small class="muted">
              If other computers can't find or reach this one, allow UDP ports 45454–45457 and 45460–45463 through its firewall. On Windows, make sure the rule also covers Public networks: Windows treats offline networks and its Mobile Hotspot as Public.
            </small>
          </section>
        {/if}
      {/if}
      </div>
    </div>

    <footer class="bar" class:dirty>
      <span class="state small">
        {#if error}<span class="error">{error}</span>
        {:else if dirty}<span class="pending">●</span> You have changes that aren't applied yet
        {:else if saved}<span class="ok">✓ Applied</span>
        {:else}<span class="muted">All changes applied</span>{/if}
      </span>
      <button type="button" class="ghost" onclick={revert} disabled={!dirty || saving}>Revert</button>
      <button type="submit" class="primary apply" disabled={!dirty || saving} title="Apply (Ctrl+S)">{saving ? "Applying…" : "Apply"}</button>
    </footer>
  </form>
</div>

{#if leaving}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="backdrop" onclick={(e) => e.target === e.currentTarget && leaveWith("stay")}>
    <div class="dialog" role="alertdialog" aria-modal="true" aria-labelledby="leave-title">
      <h2 id="leave-title">Apply your changes?</h2>
      <p class="muted">You changed settings in
        {SECTIONS.filter((x) => dirtySections.has(x.id)).map((x) => x.label).join(", ")} without applying them.</p>
      <footer>
        <button type="button" class="ghost" onclick={() => leaveWith("stay")}>Keep editing</button>
        <button type="button" class="ghost" onclick={() => leaveWith("discard")}>Discard</button>
        <button type="button" class="primary" onclick={() => leaveWith("apply")}>Apply</button>
      </footer>
    </div>
  </div>
{/if}

<style>
  .sub { display: flex; flex-direction: column; gap: 8px; padding-left: 26px; }
  .sub.off { opacity: 0.55; }
  input.mins { width: 64px; padding: 3px 6px; margin: 0 4px; }
  .profile { display: flex; align-items: center; gap: 14px; padding: 12px 14px; border: 1px solid var(--line); border-radius: 12px; }
  .profile-text { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  /* Game-style options screen: section tiles on the left, one section at a time, Apply always in reach. */
  .settings { height: 100%; display: grid; grid-template-columns: 220px 1fr; min-height: 0; }
  .menu { display: flex; flex-direction: column; gap: 4px; padding: 22px 12px; overflow: auto; border-right: 1px solid var(--line); background: color-mix(in srgb, var(--panel) 45%, transparent); }
  .menu h2 { padding: 0 10px 10px; }
  .tile {
    display: flex; align-items: center; gap: 10px; padding: 8px 10px; border: 0; border-radius: 12px; background: none;
    text-align: left; font-weight: 600; color: var(--muted); transition: background 0.12s, color 0.12s, transform 0.12s;
  }
  .tile:hover { background: var(--raised); color: var(--text); transform: translateX(2px); }
  .tile.on { background: var(--accent-soft); color: var(--text); box-shadow: inset 3px 0 0 var(--accent); }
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
