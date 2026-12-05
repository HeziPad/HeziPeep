<script lang="ts">
  import { errorText, t } from "$lib/i18n/index.svelte";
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
      onError(errorText(e));
      busy = false;
    }
  }
</script>

{#if upd?.can_install && later !== upd.held}
  <div class="bar fixbar" role="status">
    <span class="grow">
      <strong>Peeps {upd.held}</strong> {t("upd.ready")}{upd.from ? ` ${t("upd.from", { name: nameOf(upd.from) })}` : ""}.
      {t("upd.restarts")}
    </span>
    <button class="ghost" onclick={() => (later = upd?.held ?? null)}>{t("upd.later")}</button>
    <button class="primary" disabled={busy} onclick={install}>{busy ? t("upd.starting") : t("upd.installNow")}</button>
  </div>
{/if}

<style>
  .bar {
    display: flex; align-items: center; gap: 10px; padding: 8px 20px;
    background: color-mix(in srgb, var(--accent) 12%, var(--panel)); border-bottom: 1px solid var(--line);
  }
</style>
