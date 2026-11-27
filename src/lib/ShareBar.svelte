<script lang="ts">
  import { stopShare, watchShare, type ShareView } from "$lib/api";

  let { share, peerName, groupName = null, onError }: {
    share: ShareView; peerName: string; groupName?: string | null; onError: (e: string) => void;
  } = $props();

  async function run(f: () => Promise<void>) {
    try {
      await f();
    } catch (e) {
      onError(String(e));
    }
  }
</script>

<div class="bar" class:mine={share.outgoing} role="region" aria-label="Screen sharing">
  <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
    <rect x="2" y="3" width="20" height="14" rx="2" /><path d="M8 21h8M12 17v4" />
  </svg>
  {#if share.outgoing && groupName}
    <span class="text">
      You're presenting to <strong>{groupName}</strong>
      <span class="muted">· {share.viewers ? `${share.viewers} watching` : "nobody is watching yet"}</span>
    </span>
    <button class="stop" onclick={() => run(stopShare)}>Stop presenting</button>
  {:else if share.outgoing}
    <span class="text">
      You're sharing your screen with <strong>{peerName}</strong>
      <span class="muted">· {share.viewers ? "they're watching" : "waiting for them to open it"}</span>
    </span>
    <button class="stop" onclick={() => run(stopShare)}>Stop sharing</button>
  {:else}
    <span class="text">
      <strong>{peerName}</strong> {groupName ? "is presenting in" : "is sharing their screen"}
      {#if groupName}<strong>{groupName}</strong>{/if}
    </span>
    <button class="primary" onclick={() => run(() => watchShare(share.id))}>
      {share.status === "watching" ? "Show" : "Watch"}
    </button>
  {/if}
</div>

<style>
  .bar {
    display: flex; align-items: center; gap: 10px; padding: 9px 20px;
    background: color-mix(in srgb, var(--accent) 12%, var(--panel)); border-bottom: 1px solid var(--line);
  }
  .bar.mine { background: color-mix(in srgb, #d64545 12%, var(--panel)); }
  .text { flex: 1; min-width: 0; }
  .stop { padding: 6px 12px; border-radius: 8px; border: 0; background: #d64545; color: #fff; font-weight: 600; }
  .primary { padding: 6px 14px; }
</style>
