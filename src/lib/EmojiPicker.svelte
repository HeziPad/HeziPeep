<script lang="ts">
  import { t, type Key } from "$lib/i18n/index.svelte";
  import { onMount } from "svelte";
  import { EMOJI, recentEmoji, rememberEmoji } from "$lib/emoji";

  /** `align`: which side of the button the picker lines up with ("start" = the reading side). */
  let { onPick, onClose, align = "start" }: { onPick: (e: string) => void; onClose: () => void; align?: "start" | "end" } = $props();

  let query = $state("");
  let recent = $state<string[]>([]);
  let search: HTMLInputElement | undefined = $state();

  const found = $derived.by(() => {
    const q = query.trim().toLowerCase();
    if (!q) return null;
    return EMOJI.flatMap((c) => c.items).filter((i) => i.toLowerCase().includes(q)).map((i) => i.split(" ")[0]);
  });

  function pick(e: string) {
    rememberEmoji(e);
    onPick(e);
  }

  function jump(name: string) {
    document.getElementById(`emoji-${name}`)?.scrollIntoView({ block: "start" });
  }

  onMount(() => {
    recent = recentEmoji();
    search?.focus();
  });
</script>

<svelte:window onkeydown={(e) => e.key === "Escape" && onClose()} />
<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="scrim" onclick={onClose}></div>
<div class="picker" class:end={align === "end"} role="dialog" aria-label={t("emoji.dialog")}>
  <input bind:this={search} bind:value={query} placeholder={t("emoji.search")} aria-label={t("emoji.search")}
    onkeydown={(e) => { if (e.key === "Enter" && found?.length) { e.preventDefault(); pick(found[0]); } }} />
  {#if !found}
    <div class="tabs">
      {#each EMOJI as c (c.name)}<button type="button" title={t(`emoji.${c.name}` as Key)} onclick={() => jump(c.name)}>{c.icon}</button>{/each}
    </div>
  {/if}
  <div class="grid-wrap">
    {#if found}
      {#if found.length === 0}<p class="muted small none">{t("emoji.none")}</p>{/if}
      <div class="grid">{#each found as e (e)}<button type="button" onclick={() => pick(e)}>{e}</button>{/each}</div>
    {:else}
      {#if recent.length}
        <div class="cat small muted">{t("emoji.recent")}</div>
        <div class="grid">{#each recent as e (e)}<button type="button" onclick={() => pick(e)}>{e}</button>{/each}</div>
      {/if}
      {#each EMOJI as c (c.name)}
        <div class="cat small muted" id={`emoji-${c.name}`}>{t(`emoji.${c.name}` as Key)}</div>
        <div class="grid">
          {#each c.items as i (i)}
            {@const e = i.split(" ")[0]}
            <button type="button" title={i.slice(e.length + 1)} onclick={() => pick(e)}>{e}</button>
          {/each}
        </div>
      {/each}
    {/if}
  </div>
</div>

<style>
  .scrim { position: fixed; inset: 0; z-index: 45; }
  .picker {
    position: absolute; bottom: calc(100% + 6px); inset-inline-start: 0; z-index: 46; width: 330px; height: 340px;
    display: flex; flex-direction: column; gap: 6px; padding: 8px;
    background: var(--panel); border: 1px solid var(--line); border-radius: 12px; box-shadow: 0 12px 40px rgba(0, 0, 0, 0.22);
  }
  .picker.end { inset-inline-start: auto; inset-inline-end: 0; }
  input { width: 100%; padding: 6px 10px; }
  .tabs { display: flex; justify-content: space-between; }
  .tabs button { border: 0; background: none; font-size: 17px; padding: 3px 5px; border-radius: 6px; }
  .tabs button:hover { background: var(--bg); }
  .grid-wrap { overflow-y: auto; flex: 1; }
  .cat { padding: 6px 4px 2px; position: sticky; top: 0; background: var(--panel); }
  .grid { display: grid; grid-template-columns: repeat(8, 1fr); }
  .grid button {
    border: 0; background: none; font-size: 22px; line-height: 1; padding: 5px 0; border-radius: 8px;
    font-family: "Segoe UI Emoji", "Noto Color Emoji", "Apple Color Emoji", sans-serif;
  }
  .grid button:hover { background: var(--accent-soft); }
  .none { text-align: center; }
</style>
