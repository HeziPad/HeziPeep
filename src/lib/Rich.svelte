<script lang="ts">
  // A translated sentence whose values (names) are shown bold, wherever the language puts
  // them: "{name} is sharing their screen" / "שיתוף מסך מ־{name}".
  import { t, type Key } from "$lib/i18n/index.svelte";

  let { key, values }: { key: Key; values: Record<string, string> } = $props();

  // Fill with markers, then split on them: each odd part is a value's name.
  const parts = $derived(t(key, Object.fromEntries(Object.keys(values).map((k) => [k, `\u0000${k}\u0000`]))).split("\u0000"));
</script>

{#each parts as p, i (i)}{#if i % 2}<strong><bdi>{values[p]}</bdi></strong>{:else}{p}{/if}{/each}
