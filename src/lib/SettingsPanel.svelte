<script lang="ts">
  import { onMount } from "svelte";
  import { ask, open, save as saveDialog } from "@tauri-apps/plugin-dialog";
  import {
    backupIdentity, getSettings, listAudioDevices, restoreIdentity, saveSettings, type AudioDevice, type SelfInfo, type Settings,
  } from "$lib/api";

  let { me, onSaved }: { me: SelfInfo | null; onSaved: () => void } = $props();

  let form = $state({ name: "", ranges: "", manual: "", ttl: 1, downloads: "", input: "", output: "", processing: true, dnd: false, invisible: false });
  let inputs = $state<AudioDevice[]>([]);
  let outputs = $state<AudioDevice[]>([]);
  let error = $state("");
  let saving = $state(false);
  let saved = $state(false);

  function fill(s: Settings) {
    form = {
      name: s.display_name,
      ranges: s.scan_ranges.join("\n"),
      manual: s.manual_peers.join("\n"),
      ttl: s.multicast_ttl,
      downloads: s.download_dir,
      input: s.input_device,
      output: s.output_device,
      processing: s.voice_processing,
      dnd: s.do_not_disturb,
      invisible: s.invisible,
    };
  }

  const lines = (t: string) => t.split("\n").map((l) => l.trim()).filter(Boolean);

  async function save(e: Event) {
    e.preventDefault();
    saving = true;
    error = "";
    saved = false;
    try {
      fill(await saveSettings({
        display_name: form.name,
        scan_ranges: lines(form.ranges),
        manual_peers: lines(form.manual),
        multicast_ttl: Number(form.ttl) || 1,
        download_dir: form.downloads,
        input_device: form.input,
        output_device: form.output,
        voice_processing: form.processing,
        do_not_disturb: form.dnd,
        invisible: form.invisible,
      }));
      onSaved();
      saved = true;
      setTimeout(() => (saved = false), 2500);
    } catch (err) {
      error = String(err);
    } finally {
      saving = false;
    }
  }

  let idNote = $state("");
  let idError = $state("");

  async function backUp() {
    idNote = idError = "";
    const path = await saveDialog({
      title: "Back up this computer's identity",
      defaultPath: `HeziPeep identity - ${form.name || "this computer"}.json`,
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

  onMount(async () => {
    fill(await getSettings());
    const d = await listAudioDevices();
    inputs = d.inputs.filter((x) => !x.default);
    outputs = d.outputs.filter((x) => !x.default);
  });
</script>

<form class="settings" onsubmit={save}>
  <h2>Settings</h2>

  <label>
    <span>Your name</span>
    <input bind:value={form.name} maxlength="64" required />
    <small class="muted">Other computers see you by this name.</small>
  </label>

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
    <label class="check">
      <input type="checkbox" bind:checked={form.dnd} />
      <span>Do not disturb: incoming calls show without ringing (unanswered ones are kept as missed calls)</span>
    </label>
    <label class="check">
      <input type="checkbox" bind:checked={form.invisible} />
      <span>Invisible: others see you as offline, but you still get messages and calls</span>
    </label>
  </fieldset>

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
  .settings { max-width: 560px; display: flex; flex-direction: column; gap: 18px; padding: 28px 32px; }
  label, .field { display: flex; flex-direction: column; gap: 6px; }
  label > span, .field > span { font-weight: 600; }
  .folder { display: flex; gap: 8px; }
  .idbuttons { display: flex; gap: 8px; margin-bottom: 10px; }
  fieldset { border: 1px solid var(--line); border-radius: 10px; padding: 12px 14px 14px; margin: 0; display: flex; flex-direction: column; gap: 12px; }
  legend { font-weight: 600; padding: 0 6px; }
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
