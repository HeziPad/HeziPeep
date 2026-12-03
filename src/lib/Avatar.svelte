<script lang="ts">
  import { avatarUrl, colorOf, initials } from "$lib/api";
  import { builtinSvg } from "$lib/avatars";
  import { looks } from "$lib/looks.svelte";

  let {
    id,
    name,
    color,
    avatar,
    size = 34,
    group = false,
    online,
    presence = "",
    ring = false,
  }: {
    /** Person or group id; its look comes from the shared `looks` unless given here. */
    id: string;
    name?: string;
    color?: string;
    avatar?: string;
    size?: number;
    /** Rounded square instead of a circle. */
    group?: boolean;
    /** Show the online dot (undefined = no dot). */
    online?: boolean;
    /** "busy" or "away" colors the online dot (red, amber). */
    presence?: string;
    /** A colored ring (speaking in a call). */
    ring?: boolean;
  } = $props();

  const look = $derived(looks.byId[id]);
  const shownName = $derived(name ?? look?.name ?? "?");
  const shownColor = $derived(colorOf(id, color ?? look?.color));
  const key = $derived(avatar ?? look?.avatar ?? "");
  const svg = $derived(builtinSvg(key));
  /** Others' photos can be switched off in Settings; mine always show. */
  const custom = $derived(key.startsWith("c:") && (looks.showPictures || id === looks.me) ? key : "");

  let img = $state<string | null>(null);
  $effect(() => {
    const k = custom;
    img = null;
    if (!k) return;
    let live = true;
    avatarUrl(k, id === looks.me ? null : id).then((u) => {
      if (live) img = u;
    });
    return () => (live = false);
  });
</script>

<span class="av" class:group class:ring style:--c={shownColor} style:width="{size}px" style:height="{size}px"
  style:font-size="{Math.round(size * 0.4)}px" role="img" aria-label={shownName}>
  <span class="face">
    {#if img}
      <img src={img} alt="" draggable="false" />
    {:else if svg}
      <svg viewBox="0 0 64 64" aria-hidden="true">{@html svg}</svg>
    {:else}
      {initials(shownName)}
    {/if}
  </span>
  {#if online !== undefined}<span class="dot" class:on={online} class:busy={online && presence === "busy"}
      class:away={online && presence === "away"}></span>{/if}
</span>

<style>
  .av { position: relative; flex: none; display: inline-grid; border-radius: 50%; }
  .face {
    width: 100%; height: 100%; border-radius: inherit; overflow: hidden; display: grid; place-items: center;
    background: var(--c); color: #fff; font-weight: 650; letter-spacing: 0.02em; user-select: none;
  }
  .group { border-radius: 30%; }
  .ring { box-shadow: 0 0 0 2px var(--panel), 0 0 0 4px var(--ok); }
  .av { transition: box-shadow 0.15s; }
  img, svg { width: 100%; height: 100%; display: block; object-fit: cover; }
  .dot.busy { background: var(--err); }
  .dot.away { background: #e5a50a; }
  .dot { width: 30%; height: 30%; min-width: 9px; min-height: 9px; max-width: 13px; max-height: 13px; }
</style>
