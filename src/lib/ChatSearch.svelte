<script lang="ts">
  import { t } from "$lib/i18n/index.svelte";
  import { onMount } from "svelte";
  import { day, clock } from "$lib/api";

  type Hit = { id: string; ts: number; who: string; text: string };
  let { search, onPick, onClose }: { search: (q: string) => Promise<Hit[]>; onPick: (id: string) => void; onClose: () => void } = $props();

  let query = $state("");
  let hits = $state<Hit[] | null>(null);
  let input: HTMLInputElement | undefined = $state();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let seq = 0;

  function changed() {
    clearTimeout(timer);
    const q = query.trim();
    if (q.length < 2) {
      hits = null;
      return;
    }
    timer = setTimeout(async () => {
      const mine = ++seq;
      const found = await search(q).catch(() => []);
      if (mine === seq) hits = found;
    }, 200);
  }

  /** The text around the first match, with the match marked. */
  function snippet(text: string): [string, string, string] {
    const q = query.trim().toLowerCase();
    const i = text.toLowerCase().indexOf(q);
    if (i < 0) return [text.slice(0, 120), "", ""];
    const from = Math.max(0, i - 40);
    return [(from > 0 ? "…" : "") + text.slice(from, i), text.slice(i, i + q.length), text.slice(i + q.length, i + q.length + 80)];
  }

  onMount(() => input?.focus());
</script>

<div class="search">
  <div class="bar">
    <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7" /><path d="M21 21l-4.3-4.3" /></svg>
    <input bind:this={input} bind:value={query} oninput={changed} dir="auto" placeholder={t("search.placeholder")}
      onkeydown={(e) => { if (e.key === "Escape") onClose(); if (e.key === "Enter" && hits?.length) onPick(hits[0].id); }} />
    {#if hits}<span class="muted small">{t("search.found", { n: hits.length === 200 ? "200+" : hits.length })}</span>{/if}
    <button type="button" class="x" aria-label={t("search.close")} onclick={onClose}>✕</button>
  </div>
  {#if hits && hits.length}
    <ul class="hits">
      {#each hits as h (h.id)}
        {@const [a, b, c] = snippet(h.text)}
        <li>
          <button type="button" onclick={() => onPick(h.id)}>
            <span class="when muted small"><bdi>{h.who}</bdi> · {day(h.ts)} {clock(h.ts)}</span>
            <span class="what" dir="auto">{a}<mark>{b}</mark>{c}</span>
          </button>
        </li>
      {/each}
    </ul>
  {:else if hits}
    <p class="muted small none">{t("search.nothing")}</p>
  {/if}
</div>

<style>
  .search { border-bottom: 1px solid var(--line); background: var(--panel); }
  .bar { display: flex; align-items: center; gap: 10px; padding: 8px 20px; color: var(--muted); }
  .bar input { flex: 1; }
  .x { border: 0; background: none; color: var(--muted); padding: 4px 8px; border-radius: 6px; }
  .x:hover { background: var(--bg); }
  .hits { list-style: none; margin: 0; padding: 0 12px 8px; max-height: 240px; overflow: auto; }
  .hits button { width: 100%; text-align: start; border: 0; background: none; padding: 6px 8px; border-radius: 8px; display: flex; flex-direction: column; gap: 1px; }
  .hits button:hover { background: var(--bg); }
  .what { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  mark { background: color-mix(in srgb, #e5a50a 40%, transparent); color: inherit; border-radius: 3px; }
  .none { padding: 0 20px 10px; margin: 0; }
</style>
