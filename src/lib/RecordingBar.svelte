<script lang="ts">
  import { openRecording, sendFiles, sendGroupFiles, type RecordingView } from "$lib/api";

  let { rec, sendTo, onClose, onError, onInfo }: {
    /** A finished recording of my share. */
    rec: RecordingView;
    /** Who it can be sent to (the person or group it was shared with), or null. */
    sendTo: string | null;
    onClose: () => void;
    onError: (e: string) => void;
    onInfo: (m: string) => void;
  } = $props();

  let sending = $state(false);
  const fileName = (p: string) => p.split(/[\\/]/).pop() ?? p;

  async function run(f: () => Promise<void>) {
    try {
      await f();
    } catch (e) {
      onError(String(e));
    }
  }

  async function send() {
    sending = true;
    await run(async () => {
      if (rec.group_id) await sendGroupFiles(rec.group_id, rec.files);
      else await sendFiles(rec.peer_id, rec.files);
      onInfo(`Sending the recording to ${sendTo}.`);
      onClose();
    });
    sending = false;
  }
</script>

<div class="bar fixbar" class:failed={!rec.files.length} role="status" aria-label="Recording">
  <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
    <rect x="2" y="5" width="14" height="14" rx="2" /><path d="m16 10 6-4v12l-6-4" />
  </svg>
  <span class="text grow">
    {#if rec.files.length}
      Recording saved: <strong title={rec.files.join("\n")}>{rec.files.map(fileName).join(", ")}</strong>
      {#if rec.error}<span class="warn">· {rec.error}</span>{/if}
    {:else}
      <span class="warn">{rec.error ?? "Nothing was recorded."}</span>
    {/if}
  </span>
  {#if rec.files.length}
    <button class="ghost" onclick={() => run(() => openRecording(rec.files[0], false))}>Play</button>
    <button class="ghost" onclick={() => run(() => openRecording(rec.files[0], true))}>Show in folder</button>
    {#if sendTo}
      <button class="primary" disabled={sending} onclick={send} title="Offer the file to {sendTo}, like any file">Send to {sendTo}</button>
    {/if}
  {/if}
  <button class="close" onclick={onClose} aria-label="Close">×</button>
</div>

<style>
  .bar {
    display: flex; align-items: center; gap: 10px; padding: 8px 20px;
    background: color-mix(in srgb, var(--ok) 12%, var(--panel)); border-bottom: 1px solid var(--line);
  }
  .bar.failed { background: color-mix(in srgb, #d64545 12%, var(--panel)); }
  .text { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .warn { color: #d64545; }
  .primary { padding: 6px 12px; }
  .close { border: 0; background: none; font-size: 18px; line-height: 1; padding: 2px 6px; color: var(--muted); }
</style>
