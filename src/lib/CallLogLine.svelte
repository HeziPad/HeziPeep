<script lang="ts">
  import { callLogText, clock, type CallLogEntry } from "$lib/api";

  /** One call in a chat's timeline. `action`: e.g. "Call back" for a missed call. */
  let { e, group = false, name, action = null, onAction }: {
    e: CallLogEntry; group?: boolean; name?: string; action?: string | null; onAction?: () => void;
  } = $props();
  const peep = $derived(e.outcome === "peep");
  const bad = $derived(!peep && (e.outcome === "missed" || (e.outgoing && e.outcome !== "answered")));
</script>

<div class="line" class:bad={e.outcome === "missed"} class:peep>
  <span class="pill small">
    {#if peep}<span class="chick" aria-hidden="true">🐥</span>{:else}
    <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
      {#if bad}
        <path d="M22 16.9v3a2 2 0 0 1-2.2 2 19.8 19.8 0 0 1-8.6-3.1 19.5 19.5 0 0 1-6-6A19.8 19.8 0 0 1 2.1 4.2 2 2 0 0 1 4.1 2h3a2 2 0 0 1 2 1.7c.1.9.4 1.8.7 2.7a2 2 0 0 1-.5 2.1L8 9.8a16 16 0 0 0 6 6l1.3-1.3a2 2 0 0 1 2.1-.4c.9.3 1.8.6 2.7.7a2 2 0 0 1 1.7 2zM16 2l6 6M22 2l-6 6" />
      {:else}
        <path d="M22 16.9v3a2 2 0 0 1-2.2 2 19.8 19.8 0 0 1-8.6-3.1 19.5 19.5 0 0 1-6-6A19.8 19.8 0 0 1 2.1 4.2 2 2 0 0 1 4.1 2h3a2 2 0 0 1 2 1.7c.1.9.4 1.8.7 2.7a2 2 0 0 1-.5 2.1L8 9.8a16 16 0 0 0 6 6l1.3-1.3a2 2 0 0 1 2.1-.4c.9.3 1.8.6 2.7.7a2 2 0 0 1 1.7 2z" />
      {/if}
    </svg>{/if}
    <span>{callLogText(e, group, name)}</span>
    <span class="time">{clock(e.ts)}</span>
    {#if action && onAction}<button class="link" onclick={onAction}>{action}</button>{/if}
  </span>
</div>

<style>
  .line { display: flex; justify-content: center; margin: 6px 0; }
  .pill {
    display: inline-flex; align-items: center; gap: 7px; padding: 4px 12px; border-radius: 999px;
    background: var(--panel); border: 1px solid var(--line); color: var(--muted);
  }
  .line.bad .pill { color: var(--err); border-color: color-mix(in srgb, var(--err) 35%, var(--line)); }
  .time { opacity: 0.75; }
  .line.peep .pill { color: var(--accent-strong); border-color: color-mix(in srgb, var(--accent) 35%, var(--line)); }
  .chick { font-size: 14px; line-height: 1; }
  .pill .link { font-size: inherit; }
</style>
