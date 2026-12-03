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

  async function save(e: Event) {
    e.preventDefault();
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
    } catch (err) {
      error = String(err);
    } finally {
      saving = false;
    }
  }

  let upd = $state<UpdateInfo | null>(null);
  let updNote = $state("");
  let updError = $state("");

  async function loadUpdate() {
    updNote = updError = "";
    const path = await open({ title: "Choose the new HeziPeep installer (its .sig file must be next to it)", filters: [{ name: "Installer", extensions: ["exe"] }] });
    if (typeof path !== "string") return;
    try {
      upd = await loadUpdateFile(path);
      updNote = `Version ${upd.held} checked and ready. Other computers running HeziPeep get it from this one automatically.`;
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
      defaultPath: `HeziPeep identity - ${me?.name || "this computer"}.json`,
      filters: [{ name: "HeziPeep identity", extensions: ["json"] }],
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
    const path = await open({ title: "Restore an identity backup", filters: [{ name: "HeziPeep identity", extensions: ["json"] }] });
    if (typeof path !== "string") return;
    const ok = await ask(
      "This computer will become the one in the backup: everyone will see it as that computer again. " +
        "Its groups and their recent messages come back from the other members; 1:1 chat history doesn't. " +
        "Don't run the same identity on two computers at once.\n\nHeziPeep restarts. Continue?",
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

<form class="settings" onsubmit={save}>
  <h2>Settings</h2>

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

  <fieldset>
    <legend>Appearance</legend>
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
  </fieldset>

  <label>
    <span>IP ranges on other subnets</span>
    <textarea rows="4" bind:value={form.ranges} placeholder={"10.0.2.0/24\n192.168.20.10-192.168.20.60"}></textarea>
    <small class="muted">One per line. HeziPeep checks these addresses every 5 minutes. Ranges can be up to a /16 (65,536 addresses).</small>
  </label>

  <label>
    <span>Specific computers</span>
    <textarea rows="3" bind:value={form.manual} placeholder={"10.0.5.20\nreception-pc\n10.0.6.4:45455"}></textarea>
    <small class="muted">One per line: an IP address or computer name, optionally with a port. Checked every 10 seconds.</small>
  </label>

  <div class="field">
    <span>Received files</span>
    <div class="folder">
      <input bind:value={form.downloads} placeholder={me?.download_dir ?? ""} aria-label="Folder for received files" />
      <button type="button" class="ghost" onclick={chooseFolder}>Choose…</button>
    </div>
    <small class="muted">Leave empty to use {me?.download_dir ?? "your Downloads folder"}.</small>
  </div>

  <fieldset>
    <legend>Notifications</legend>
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
      <span>Closing the window keeps HeziPeep running in the tray</span>
    </label>
    <small class="muted">So you stay reachable after closing the window. Quit from the tray icon's menu. (On Linux, the tray needs the AppIndicator extension, which Ubuntu has.)</small>
  </fieldset>

  <fieldset>
    <legend>Chat</legend>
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
  </fieldset>

  <fieldset>
    <legend>Sounds</legend>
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
  </fieldset>

  <fieldset>
    <legend>Status</legend>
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
  </fieldset>

  <fieldset>
    <legend>Calls</legend>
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
  </fieldset>

  <fieldset>
    <legend>Screen sharing</legend>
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
  </fieldset>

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

  {#if error}<p class="error">{error}</p>{/if}
  <div class="actions">
    <button type="submit" class="primary" disabled={saving}>{saving ? "Saving…" : "Save"}</button>
    {#if saved}<span class="ok">Saved</span>{/if}
  </div>

  {#if me}
    <section class="about">
      <h3>This computer</h3>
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
        (download <code>HeziPeep_x.y.z_x64-setup.exe</code> and its <code>.sig</code> file from the release
        into the same folder), and the others get it within a minute. Only installers signed by the
        HeziPeep release key are accepted.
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
</form>

<style>
  .sub { display: flex; flex-direction: column; gap: 8px; padding-left: 26px; }
  .sub.off { opacity: 0.55; }
  input.mins { width: 64px; padding: 3px 6px; margin: 0 4px; }
  .profile { display: flex; align-items: center; gap: 14px; padding: 12px 14px; border: 1px solid var(--line); border-radius: 12px; }
  .profile-text { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .settings { max-width: 560px; display: flex; flex-direction: column; gap: 18px; padding: 28px 32px; }
  label, .field { display: flex; flex-direction: column; gap: 6px; }
  label > span, .field > span { font-weight: 600; }
  .folder { display: flex; gap: 8px; }
  .idbuttons { display: flex; gap: 8px; margin-bottom: 10px; }
  fieldset { border: 1px solid var(--line); border-radius: 10px; padding: 12px 14px 14px; margin: 0; display: flex; flex-direction: column; gap: 12px; }
  legend { font-weight: 600; padding: 0 6px; }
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
  .actions { display: flex; align-items: center; gap: 12px; }
  .ok { color: var(--ok); }
  .error { color: var(--err); margin: 0; }
  .about { border-top: 1px solid var(--line); padding-top: 18px; }
  .about dl { margin: 0 0 10px; }
</style>
