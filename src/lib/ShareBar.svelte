<script lang="ts">
  import { untrack } from "svelte";
  import {
    BITRATE_OPTIONS, BITRATE_UNLIMITED, answerControlRequest, endControl, fmtMbps, offerControl, setShareBitrate, setShareMode, setShareSound,
    duration, recordingTitle, shareStats, startRecording, statRates, stopRecording, stopShare, watchShare,
    type ShareMode, type ShareView, type StreamStats,
  } from "$lib/api";

  let { share, peerName, groupName = null, nameOf, onError }: {
    share: ShareView; peerName: string; groupName?: string | null; nameOf: (id: string) => string; onError: (e: string) => void;
  } = $props();

  /** Watchers who could be given control (not the one who has it). */
  const canGive = $derived(share.outgoing && share.can_control ? share.watchers.filter((w) => w !== share.controller) : []);

  async function run(f: () => Promise<void>) {
    try {
      await f();
    } catch (e) {
      onError(String(e));
    }
  }

  // Sharer's stats line, from readings one second apart.
  let rates = $state<ReturnType<typeof statRates> | null>(null);
  $effect(() => {
    if (!share.outgoing) return;
    let prev: StreamStats | null = null;
    let prevAt = 0;
    const timer = setInterval(async () => {
      const s = await shareStats().catch(() => null);
      const now = performance.now();
      if (s && prev) rates = statRates(prev, s, (now - prevAt) / 1000);
      prev = s;
      prevAt = now;
    }, 1000);
    return () => clearInterval(timer);
  });

  // How long the recording has been going (counted here; the bar stays while sharing).
  let recStart = $state<number | null>(null);
  let now = $state(Date.now());
  $effect(() => {
    if (!share.outgoing || !share.recording) {
      recStart = null;
      return;
    }
    untrack(() => (recStart ??= Date.now()));
    now = Date.now();
    const timer = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(timer);
  });

  function toggleRecording() {
    run(async () => {
      if (share.recording) await stopRecording();
      else await startRecording(recordingTitle(groupName ? `${groupName} presentation` : `Screen share with ${peerName}`));
    });
  }

  const shortLabel = (kbps: number) => (kbps === 0 ? "Auto" : kbps === BITRATE_UNLIMITED ? "No limit" : `${kbps / 1000} Mbit/s`);
</script>

{#snippet controls()}
  <button class="rec" class:on={share.recording} aria-pressed={share.recording} onclick={toggleRecording}
    title={share.recording
      ? "Recording your screen and sound (your computer's sound and, in a call, your microphone). Click to stop and save."
      : "Record this share to a video file (screen, your computer's sound and, in a call, your microphone). Viewers see that you're recording."}>
    <span class="rec-dot" aria-hidden="true"></span>
    {share.recording ? `Stop recording · ${duration(now - (recStart ?? now))}` : "Record"}
  </button>
  <div class="modes" role="group" aria-label="Picture">
    {#each [["sharp", "Sharp", "30 fps: text and details stay crisp"], ["smooth", "Smooth", "Up to 60 fps for scrolling and video, on the same bitrate limit"]] as [m, label, tip] (m)}
      <button class:on={share.mode === m} aria-pressed={share.mode === m} title={tip}
        onclick={() => run(() => setShareMode(m as ShareMode))}>{label}</button>
    {/each}
  </div>
  <button class="sound" class:on={share.sound} aria-pressed={share.sound} onclick={() => run(() => setShareSound(!share.sound))}
    title={share.sound ? "Your computer's sound is shared (everything it plays, also a call's voices). Click to stop." : "Share your computer's sound too (for a video, music…)"}>
    {#if share.sound}
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M11 5 6 9H2v6h4l5 4V5zM15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14" /></svg>
    {:else}
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M11 5 6 9H2v6h4l5 4V5zM23 9l-6 6M17 9l6 6" /></svg>
    {/if}
    Sound
  </button>
  <select class="rate" value={share.bitrate_kbps} title="Bitrate limit for this share (the default is in Settings)"
    onchange={(e) => run(() => setShareBitrate(Number((e.currentTarget as HTMLSelectElement).value)))}>
    {#each BITRATE_OPTIONS as o (o.kbps)}<option value={o.kbps}>{shortLabel(o.kbps)}</option>{/each}
  </select>
  {#if canGive.length === 1 && !share.control_offer}
    <button class="ghost give" onclick={() => run(() => offerControl(canGive[0]))}
      title="Let {nameOf(canGive[0])} use your mouse and keyboard. They have to accept, and you can take it back any time.">Give control</button>
  {:else if canGive.length > 1 && !share.control_offer}
    <select class="give" value="" aria-label="Give control to"
      onchange={(e) => { const p = (e.currentTarget as HTMLSelectElement).value; if (p) run(() => offerControl(p)); }}>
      <option value="" disabled>Give control…</option>
      {#each canGive as w (w)}<option value={w}>{nameOf(w)}</option>{/each}
    </select>
  {/if}
{/snippet}

{#snippet stats()}
  {#if share.outgoing && share.reason}<span class="stats warn">{share.reason}</span>{/if}
  {#if rates && share.viewers}
    <span class="stats" title="Captured: frames the screen capture delivered. Sent: frames encoded and sent. Dropped: frames left out to stay within the bitrate limit. ms: time to convert and encode one frame. Waiting for viewers: time per second the sharer held back for a viewer's network or decoder (a slow viewer lowers the frame rate instead of freezing).">
      captured {rates.fpsIn} fps · sent {rates.fpsOut} fps · {fmtMbps(rates.mbps)} Mbit/s · {rates.busyMs.toFixed(0)} ms/frame{#if rates.waitMs >= 50} · waiting for viewers {rates.waitMs} ms/s{/if}{#if rates.keys} · {rates.keys} key/s{/if}{#if rates.dropped} · {rates.dropped} dropped/s (bitrate limit){/if}
    </span>
  {/if}
{/snippet}

<div class="bar fixbar" class:mine={share.outgoing} role="region" aria-label="Screen sharing">
  <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
    <rect x="2" y="3" width="20" height="14" rx="2" /><path d="M8 21h8M12 17v4" />
  </svg>
  {#if share.outgoing && groupName}
    <span class="text grow">
      You're presenting to <strong>{groupName}</strong>
      <span class="muted">· {share.viewers ? `${share.viewers} watching` : "nobody is watching yet"}</span>
      {@render stats()}
    </span>
    {@render controls()}
    <button class="stop" onclick={() => run(stopShare)}>Stop presenting</button>
  {:else if share.outgoing}
    <span class="text grow">
      You're sharing your screen with <strong>{peerName}</strong>
      <span class="muted">· {share.viewers ? "they're watching" : "waiting for them to open it"}</span>
      {@render stats()}
    </span>
    {@render controls()}
    <button class="stop" onclick={() => run(stopShare)}>Stop sharing</button>
  {:else}
    <span class="text grow">
      <strong>{peerName}</strong> {groupName ? "is presenting in" : "is sharing their screen"}
      {#if groupName}<strong>{groupName}</strong>{/if}
      {#if share.recording}<span class="rec-badge" title="{peerName} is recording this share">● Recording</span>{/if}
    </span>
    <button class="primary" onclick={() => run(() => watchShare(share.id))}>
      {share.status === "watching" ? "Show" : "Watch"}
    </button>
  {/if}
</div>

{#if share.outgoing}
  {#each share.control_requests as p (p)}
    <div class="ctl ask fixbar" role="alertdialog" aria-label="Request to control your screen">
      <span class="text grow"><strong>{nameOf(p)}</strong> asks to control your screen (mouse and keyboard).</span>
      <button class="primary" onclick={() => run(() => answerControlRequest(p, true))}>Allow</button>
      <button class="ghost" onclick={() => run(() => answerControlRequest(p, false))}>Deny</button>
    </div>
  {/each}
  {#if share.controller}
    <div class="ctl active fixbar" role="status">
      <span class="text grow">
        <strong>{nameOf(share.controller)}</strong> is controlling your screen.
        <span class="muted">{share.control === "paused" ? "Paused while you use your mouse or keyboard." : "Move your own mouse to pause them."}</span>
      </span>
      <button class="stop" onclick={() => run(endControl)}>Take back control</button>
    </div>
  {:else if share.control_offer}
    <div class="ctl fixbar" role="status">
      <span class="text grow">Waiting for <strong>{nameOf(share.control_offer)}</strong> to accept control…</span>
      <button class="ghost" onclick={() => run(endControl)}>Cancel</button>
    </div>
  {/if}
{/if}

<style>
  .bar {
    display: flex; align-items: center; gap: 10px; padding: 9px 20px;
    background: color-mix(in srgb, var(--accent) 12%, var(--panel)); border-bottom: 1px solid var(--line);
  }
  .bar.mine { background: color-mix(in srgb, #d64545 12%, var(--panel)); }
  .text { flex: 1; min-width: 0; }
  .stats { display: block; font-size: 12px; opacity: 0.7; font-variant-numeric: tabular-nums; }
  .stop { padding: 6px 12px; border-radius: 8px; border: 0; background: #d64545; color: #fff; font-weight: 600; }
  .primary { padding: 6px 14px; }
  .modes { display: flex; border: 1px solid var(--line); border-radius: 8px; overflow: hidden; }
  .modes button { padding: 5px 10px; border: 0; border-radius: 0; background: var(--panel); color: inherit; }
  .modes button + button { border-left: 1px solid var(--line); }
  .modes button.on { background: var(--accent); color: var(--on-accent); font-weight: 600; }
  .rate { padding: 5px 6px; border-radius: 8px; }
  .sound { display: flex; align-items: center; gap: 5px; padding: 5px 10px; border-radius: 8px; border: 1px solid var(--line); background: var(--panel); color: inherit; }
  .sound.on { background: var(--accent); color: var(--on-accent); border-color: var(--accent); font-weight: 600; }
  .warn { color: #d64545; opacity: 1; }
  .rec { display: flex; align-items: center; gap: 6px; padding: 5px 10px; border-radius: 8px; border: 1px solid var(--line); background: var(--panel); color: inherit; font-variant-numeric: tabular-nums; }
  .rec-dot { width: 10px; height: 10px; border-radius: 50%; background: #d64545; }
  .rec.on { background: #d64545; color: #fff; border-color: #d64545; font-weight: 600; }
  .rec.on .rec-dot { background: #fff; border-radius: 2px; }
  .rec-badge { margin-left: 8px; padding: 2px 8px; border-radius: 999px; background: #d64545; color: #fff; font-size: 12px; font-weight: 600; white-space: nowrap; }
  .give { padding: 5px 10px; border-radius: 8px; }
  .ctl { display: flex; align-items: center; gap: 10px; padding: 8px 20px; border-bottom: 1px solid var(--line); background: var(--panel); }
  .ctl.ask { background: color-mix(in srgb, #e0a020 22%, var(--panel)); }
  .ctl.active { background: color-mix(in srgb, #d64545 22%, var(--panel)); }
  .ctl button { padding: 6px 12px; }
</style>
