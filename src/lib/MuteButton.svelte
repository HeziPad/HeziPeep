<script lang="ts">
  let { muted, onToggle }: { muted: boolean; onToggle: () => void } = $props();
</script>

<button class="ghost mute" class:active={muted} aria-pressed={muted} onclick={onToggle}
  title={muted ? "Notifications for this chat are off. Click to turn them on." : "Turn off notifications for this chat"}
  aria-label={muted ? "Unmute notifications" : "Mute notifications"}>
  <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
    <path d="M18 8a6 6 0 1 0-12 0c0 7-3 9-3 9h18s-3-2-3-9M13.7 21a2 2 0 0 1-3.4 0" />
    {#if muted}<path d="M3 3l18 18" />{/if}
  </svg>
</button>

<style>
  .mute { display: grid; place-items: center; padding: 6px 9px; }
</style>
