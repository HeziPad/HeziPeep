<script lang="ts">
  import { t } from "$lib/i18n/index.svelte";
  import { onMount } from "svelte";
  import Avatar from "$lib/Avatar.svelte";
  import type { Group, Peer } from "$lib/api";

  let { peers, groups, onPick, onClose }: {
    peers: Peer[];
    groups: Group[];
    onPick: (kind: "peer" | "group", id: string) => void;
    onClose: () => void;
  } = $props();

  let query = $state("");
  let sel = $state(0);
  let input: HTMLInputElement | undefined = $state();

  type Item = { kind: "peer" | "group"; id: string; name: string; online: boolean; unread: number };
  const items = $derived.by((): Item[] => {
    const q = query.trim().toLowerCase();
    const all: Item[] = [
      ...peers.map((p) => ({ kind: "peer" as const, id: p.id, name: p.name, online: p.online, unread: p.unread })),
      ...groups.filter((g) => g.joined).map((g) => ({ kind: "group" as const, id: g.id, name: g.name, online: false, unread: g.unread })),
    ];
    const score = (i: Item) => {
      const n = i.name.toLowerCase();
      return n.startsWith(q) ? 0 : n.split(/\s+/).some((w) => w.startsWith(q)) ? 1 : n.includes(q) ? 2 : 3;
    };
    return all
      .filter((i) => !q || score(i) < 3)
      .sort((a, b) => score(a) - score(b) || b.unread - a.unread || Number(b.online) - Number(a.online) || a.name.localeCompare(b.name))
      .slice(0, 12);
  });

  $effect(() => {
    query;
    sel = 0;
  });

  function key(e: KeyboardEvent) {
    if (e.key === "Escape") onClose();
    else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const n = items.length || 1;
      sel = (sel + (e.key === "ArrowDown" ? 1 : n - 1)) % n;
    } else if (e.key === "Enter" && items[sel]) {
      e.preventDefault();
      onPick(items[sel].kind, items[sel].id);
    }
  }

  onMount(() => input?.focus());
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="scrim" onclick={onClose}>
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="box" role="dialog" aria-label={t("qs.dialog")} tabindex="-1" onclick={(e) => e.stopPropagation()}>
    <input bind:this={input} bind:value={query} onkeydown={key} dir="auto" placeholder={t("qs.placeholder")} />
    <ul role="listbox" aria-label={t("app.chats")}>
      {#each items as it, i (it.kind + it.id)}
        <li>
          <button type="button" role="option" aria-selected={i === sel} class:sel={i === sel}
            onmouseenter={() => (sel = i)} onclick={() => onPick(it.kind, it.id)}>
            <Avatar id={it.id} name={it.name} size={28} group={it.kind === "group"} online={it.kind === "peer" ? it.online : undefined} />
            <span class="name" dir="auto">{it.name}</span>
            {#if it.kind === "group"}<span class="muted small">{t("common.group")}</span>{/if}
            {#if it.unread}<span class="badge">{it.unread}</span>{/if}
          </button>
        </li>
      {:else}
        <li class="muted small none">{t("qs.none")}</li>
      {/each}
    </ul>
    <div class="hint muted small">{t("qs.hint")}</div>
  </div>
</div>

<style>
  .scrim { position: fixed; inset: 0; z-index: 60; background: rgba(0, 0, 0, 0.3); display: flex; justify-content: center; align-items: flex-start; padding-top: 12vh; }
  .box { width: min(460px, 92vw); background: var(--panel); border: 1px solid var(--line); border-radius: 14px; box-shadow: 0 20px 60px rgba(0, 0, 0, 0.3); overflow: hidden; }
  input { width: 100%; border: 0; border-bottom: 1px solid var(--line); border-radius: 0; padding: 14px 16px; font-size: 15px; background: none; outline: none; }
  ul { list-style: none; margin: 0; padding: 6px; max-height: 50vh; overflow: auto; }
  li button { width: 100%; display: flex; align-items: center; gap: 10px; border: 0; background: none; padding: 7px 10px; border-radius: 9px; text-align: start; }
  li button.sel { background: var(--accent-soft); }
  .name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .badge { background: var(--accent); color: var(--on-accent); border-radius: 999px; font-size: 11px; padding: 1px 7px; font-weight: 600; }
  .none { padding: 10px; }
  .hint { padding: 6px 14px 10px; }
</style>
