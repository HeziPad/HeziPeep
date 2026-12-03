<script lang="ts">
  import { acceptTransfer, cancelTransfer, clock, isPicture, openTransfer, pictureUrl, size, type Transfer } from "$lib/api";
  import { looks } from "$lib/looks.svelte";

  /** `statusText` and `onCancel` replace the defaults (used for a file sent to a whole group). */
  let { t, peerName, onError, statusText, onCancel }: {
    t: Transfer; peerName: string; onError: (e: string) => void; statusText?: string; onCancel?: () => Promise<void>;
  } = $props();

  const pct = $derived(t.size ? Math.min(100, Math.floor((t.bytes / t.size) * 100)) : 100);
  const eta = $derived(t.rate > 0 ? Math.max(0, Math.round((t.size - t.bytes) / t.rate)) : null);

  function duration(s: number) {
    if (s < 60) return `${s} s`;
    if (s < 3600) return `${Math.floor(s / 60)} min ${s % 60} s`;
    return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`;
  }

  const status = $derived.by(() => {
    switch (t.status) {
      case "pending": return `Waiting for ${peerName} to come online`;
      case "offered": return t.outgoing ? `Waiting for ${peerName} to accept` : `${peerName} wants to send you a file`;
      case "transferring":
        if (t.rate > 0) return `${size(t.bytes)} of ${size(t.size)} · ${size(t.rate)}/s${eta !== null ? ` · ${duration(eta)} left` : ""}`;
        return `${size(t.bytes)} of ${size(t.size)}${t.bytes > 0 ? " · paused, resumes when connected" : ""}`;
      case "done": return t.outgoing ? "Sent" : "Saved";
      case "declined": return t.outgoing ? `${peerName} declined` : "You declined";
      case "canceled": return "Canceled";
      case "failed": return t.error ?? "Failed";
    }
  });

  /** Pictures show in the chat once they're here (setting "inline_images"). */
  let picture = $state<string | null>(null);
  const showable = $derived(looks.inlineImages && isPicture(t.name) && t.size <= 25 << 20 && (t.outgoing ? t.status !== "canceled" : t.status === "done"));
  $effect(() => {
    if (!showable) {
      picture = null;
      return;
    }
    let live = true;
    pictureUrl(t.peer_id, t.id).then((u) => live && (picture = u));
    return () => (live = false);
  });

  async function run(f: () => Promise<void>) {
    try {
      await f();
    } catch (e) {
      onError(String(e));
    }
  }
</script>

<div class="row" class:out={t.outgoing}>
  {#if picture}
    <button type="button" class="pic" title={`${t.name} · ${size(t.size)} · ${clock(t.ts)} — click to open`}
      onclick={() => run(() => openTransfer(t.peer_id, t.id, false))}>
      <img src={picture} alt={t.name} />
      {#if t.outgoing && t.status !== "done"}<span class="pic-status small">{statusText ?? status}</span>{/if}
    </button>
  {:else}
  <div class="card" class:muted-card={["declined", "canceled", "failed"].includes(t.status)}>
    <div class="top">
      <div class="icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8">
          <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" /><path d="M14 3v5h5" />
        </svg>
      </div>
      <div class="info">
        <div class="name" title={t.name}>{t.name}</div>
        <div class="small sub">{size(t.size)} · {clock(t.ts)}</div>
      </div>
    </div>

    {#if t.status === "transferring"}
      <div class="bar" role="progressbar" aria-valuenow={pct} aria-valuemin="0" aria-valuemax="100">
        <div style:width={`${pct}%`}></div>
      </div>
    {/if}
    <div class="small status" class:err={t.status === "failed"}>{statusText ?? status}</div>

    <div class="actions">
      {#if !t.outgoing && t.status === "offered"}
        <button class="primary small-btn" onclick={() => run(() => acceptTransfer(t.peer_id, t.id))}>Accept</button>
        <button class="ghost small-btn" onclick={() => run(() => cancelTransfer(t.peer_id, t.id))}>Decline</button>
      {:else if ["pending", "offered", "transferring"].includes(t.status)}
        <button class="ghost small-btn" onclick={() => run(onCancel ?? (() => cancelTransfer(t.peer_id, t.id)))}>Cancel</button>
      {:else if t.status === "done" && !t.outgoing}
        <button class="primary small-btn" onclick={() => run(() => openTransfer(t.peer_id, t.id, false))}>Open</button>
        <button class="ghost small-btn" onclick={() => run(() => openTransfer(t.peer_id, t.id, true))}>Show in folder</button>
      {/if}
    </div>
  </div>
  {/if}
</div>

<style>
  .pic { position: relative; border: 1px solid var(--line); padding: 0; border-radius: 14px; overflow: hidden; background: var(--panel); max-width: min(320px, 70%); display: block; }
  .pic img { display: block; max-width: 100%; max-height: 280px; object-fit: contain; }
  .pic-status { position: absolute; left: 6px; bottom: 6px; padding: 2px 8px; border-radius: 999px; background: rgba(0, 0, 0, 0.6); color: #fff; }
  .row { display: flex; margin: 2px 0; }
  .row.out { justify-content: flex-end; }
  .card {
    width: min(360px, 80%); padding: 10px 12px; border-radius: 14px;
    background: var(--panel); border: 1px solid var(--line);
    display: flex; flex-direction: column; gap: 8px;
  }
  .row.out .card { border-color: color-mix(in srgb, var(--accent) 45%, var(--line)); }
  .muted-card { opacity: 0.7; }
  .top { display: flex; gap: 10px; align-items: center; }
  .icon { width: 38px; height: 38px; border-radius: 10px; display: grid; place-items: center; background: var(--accent-soft); color: var(--accent-strong); flex: none; }
  .info { min-width: 0; }
  .name { font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .sub, .status { color: var(--muted); }
  .status.err { color: var(--err); }
  .bar { height: 6px; border-radius: 999px; background: var(--line); overflow: hidden; }
  .bar div { height: 100%; background: var(--accent); transition: width 0.25s linear; }
  .actions { display: flex; gap: 8px; }
  .actions:empty { display: none; }
  .small-btn { padding: 5px 12px; font-size: 13px; }
</style>
