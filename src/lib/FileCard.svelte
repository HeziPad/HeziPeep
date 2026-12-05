<script lang="ts">
  import { errorText, t } from "$lib/i18n/index.svelte";
  import { acceptTransfer, cancelTransfer, clock, isPicture, openTransfer, pictureUrl, size, type Transfer } from "$lib/api";
  import { looks } from "$lib/looks.svelte";

  /** `statusText` and `onCancel` replace the defaults (used for a file sent to a whole group). */
  let { t: tr, peerName, onError, statusText, onCancel }: {
    t: Transfer; peerName: string; onError: (e: string) => void; statusText?: string; onCancel?: () => Promise<void>;
  } = $props();

  const pct = $derived(tr.size ? Math.min(100, Math.floor((tr.bytes / tr.size) * 100)) : 100);
  const eta = $derived(tr.rate > 0 ? Math.max(0, Math.round((tr.size - tr.bytes) / tr.rate)) : null);

  function duration(s: number) {
    if (s < 60) return t("file.s", { n: s });
    if (s < 3600) return t("file.min", { m: Math.floor(s / 60), s: s % 60 });
    return t("file.h", { h: Math.floor(s / 3600), m: Math.floor((s % 3600) / 60) });
  }

  const status = $derived.by(() => {
    switch (tr.status) {
      case "pending": return t("file.waitOnline", { name: peerName });
      case "offered": return tr.outgoing ? t("file.waitAccept", { name: peerName }) : t("file.wantsToSend", { name: peerName });
      case "transferring":
        if (tr.rate > 0) {
          const p = t("file.progressRate", { done: size(tr.bytes), total: size(tr.size), rate: size(tr.rate) });
          return eta !== null ? `${p} · ${t("file.left", { time: duration(eta) })}` : p;
        }
        return t("file.progress", { done: size(tr.bytes), total: size(tr.size) }) + (tr.bytes > 0 ? ` · ${t("file.paused")}` : "");
      case "done": return tr.outgoing ? t("file.sent") : t("file.saved");
      case "declined": return tr.outgoing ? t("file.theyDeclined", { name: peerName }) : t("file.youDeclined");
      case "canceled": return t("file.canceled");
      case "failed": return tr.error ? errorText(tr.error) : t("file.failed");
    }
  });

  /** Pictures show in the chat once they're here (setting "inline_images"). */
  let picture = $state<string | null>(null);
  const showable = $derived(looks.inlineImages && isPicture(tr.name) && tr.size <= 25 << 20 && (tr.outgoing ? tr.status !== "canceled" : tr.status === "done"));
  $effect(() => {
    if (!showable) {
      picture = null;
      return;
    }
    let live = true;
    pictureUrl(tr.peer_id, tr.id).then((u) => live && (picture = u));
    return () => (live = false);
  });

  async function run(f: () => Promise<void>) {
    try {
      await f();
    } catch (e) {
      onError(errorText(e));
    }
  }
</script>

<div class="row" class:out={tr.outgoing}>
  {#if picture}
    <button type="button" class="pic" title={t("file.clickToOpen", { name: tr.name, size: size(tr.size), time: clock(tr.ts) })}
      onclick={() => run(() => openTransfer(tr.peer_id, tr.id, false))}>
      <img src={picture} alt={tr.name} />
      {#if tr.outgoing && tr.status !== "done"}<span class="pic-status small">{statusText ?? status}</span>{/if}
    </button>
  {:else}
  <div class="card" class:muted-card={["declined", "canceled", "failed"].includes(tr.status)}>
    <div class="top">
      <div class="icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8">
          <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" /><path d="M14 3v5h5" />
        </svg>
      </div>
      <div class="info">
        <div class="name" dir="auto" title={tr.name}>{tr.name}</div>
        <div class="small sub">{size(tr.size)} · {clock(tr.ts)}</div>
      </div>
    </div>

    {#if tr.status === "transferring"}
      <div class="bar" role="progressbar" aria-valuenow={pct} aria-valuemin="0" aria-valuemax="100">
        <div style:width={`${pct}%`}></div>
      </div>
    {/if}
    <div class="small status" class:err={tr.status === "failed"}>{statusText ?? status}</div>

    <div class="actions">
      {#if !tr.outgoing && tr.status === "offered"}
        <button class="primary small-btn" onclick={() => run(() => acceptTransfer(tr.peer_id, tr.id))}>{t("file.accept")}</button>
        <button class="ghost small-btn" onclick={() => run(() => cancelTransfer(tr.peer_id, tr.id))}>{t("file.decline")}</button>
      {:else if ["pending", "offered", "transferring"].includes(tr.status)}
        <button class="ghost small-btn" onclick={() => run(onCancel ?? (() => cancelTransfer(tr.peer_id, tr.id)))}>{t("common.cancel")}</button>
      {:else if tr.status === "done" && !tr.outgoing}
        <button class="primary small-btn" onclick={() => run(() => openTransfer(tr.peer_id, tr.id, false))}>{t("file.open")}</button>
        <button class="ghost small-btn" onclick={() => run(() => openTransfer(tr.peer_id, tr.id, true))}>{t("rec.showInFolder")}</button>
      {/if}
    </div>
  </div>
  {/if}
</div>

<style>
  .pic { position: relative; border: 1px solid var(--line); padding: 0; border-radius: 14px; overflow: hidden; background: var(--panel); max-width: min(320px, 70%); display: block; }
  .pic img { display: block; max-width: 100%; max-height: 280px; object-fit: contain; }
  .pic-status { position: absolute; inset-inline-start: 6px; bottom: 6px; padding: 2px 8px; border-radius: 999px; background: rgba(0, 0, 0, 0.6); color: #fff; }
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
