<script lang="ts">
  import { onMount } from "svelte";
  import { getUpdate, installUpdate, onUpdate, type UpdateInfo } from "$lib/api";

  /** "A newer version is ready" banner, shown when an update arrived from another computer. */
  let { nameOf, onError }: { nameOf: (id: string) => string; onError: (e: string) => void } = $props();

  let upd = $state<UpdateInfo | null>(null);
  let later = $state<string | null>(null);
  let busy = $state(false);

  onMount(() => {
    let off: (() => void) | undefined;
    (async () => {
      upd = await getUpdate();
      off = await onUpdate((u) => (upd = u));
    })();
    return () => off?.();
  });

  async function install() {
    busy = true;
    try {
      await installUpdate();
    } catch (e) {
      onError(String(e));
      busy = false;
    }
  }
</script>

{#if upd?.can_install && later !== upd.held}
  <div class="bar" role="status">
    <span>
      <strong>HeziPeep {upd.held}</strong> is ready to install{upd.from ? ` (from ${nameOf(upd.from)})` : ""}.
      HeziPeep closes and restarts; Windows asks for permission first.
    </span>
    <span class="spacer"></span>
    <button class="ghost" onclick={() => (later = upd?.held ?? null)}>Later</button>
    <button class="primary" disabled={busy} onclick={install}>{busy ? "Starting…" : "Install now"}</button>
  </div>
{/if}

<style>
  .bar {
    display: flex; align-items: center; gap: 10px; padding: 8px 20px;
    background: color-mix(in srgb, var(--accent) 12%, var(--panel)); border-bottom: 1px solid var(--line);
  }
  .spacer { flex: 1; }
</style>
