<script lang="ts">
  import { STATUS_PRESETS, getSettings, saveSettings, type PresenceView, type Settings } from "$lib/api";

  let { settings, presence, onSaved, onClose, onError }: {
    settings: Settings; presence: PresenceView | null;
    onSaved: (s: Settings) => void; onClose: () => void; onError: (e: string) => void;
  } = $props();

  // svelte-ignore state_referenced_locally
  let text = $state(settings.status_text);

  const CHOICES = [
    { id: "available", label: "Available", hint: "", cls: "on" },
    { id: "busy", label: "Busy", hint: "No ringing and no pop-ups", cls: "busy" },
    { id: "away", label: "Away", hint: "", cls: "away" },
  ] as const;

  async function change(patch: Partial<Settings>) {
    try {
      // Re-read so nothing changed elsewhere (e.g. the tray menu) is undone.
      onSaved(await saveSettings({ ...(await getSettings()), ...patch }));
    } catch (e) {
      onError(String(e));
    }
  }

  function saveText(t: string) {
    text = t;
    change({ status_text: t });
  }
</script>

<svelte:window onkeydown={(e) => e.key === "Escape" && onClose()} />
<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="scrim" onclick={onClose}></div>
<div class="menu" role="dialog" aria-label="Your status">
  <div class="choices" role="radiogroup" aria-label="Presence">
    {#each CHOICES as c (c.id)}
      <button role="radio" aria-checked={settings.presence === c.id} class:sel={settings.presence === c.id}
        onclick={() => change({ presence: c.id })}>
        <span class="dot {c.cls}"></span>
        <span class="text"><span>{c.label}</span>{#if c.hint}<small class="muted">{c.hint}</small>{/if}</span>
        {#if settings.presence === c.id}<span class="tick">✓</span>{/if}
      </button>
    {/each}
    <button role="switch" aria-checked={settings.invisible} class:sel={settings.invisible} onclick={() => change({ invisible: !settings.invisible })}>
      <span class="dot"></span>
      <span class="text"><span>Invisible</span><small class="muted">Look offline, still get messages and calls</small></span>
      {#if settings.invisible}<span class="tick">✓</span>{/if}
    </button>
  </div>
  {#if presence?.auto_away}
    <p class="note small">You show as <strong>Away</strong>: no mouse or keyboard for {settings.away_minutes} minutes. It goes back by itself.</p>
  {/if}
  <form class="say" onsubmit={(e) => { e.preventDefault(); saveText(text); }}>
    <label for="status-text" class="small muted">Status message</label>
    <div class="row">
      <input id="status-text" bind:value={text} maxlength="80" placeholder="What's up? e.g. At lunch" />
      {#if settings.status_text}<button type="button" class="link" onclick={() => saveText("")}>Clear</button>{/if}
    </div>
    <div class="presets">
      {#each STATUS_PRESETS as p (p)}
        <button type="button" class="chip" class:sel={settings.status_text === p} onclick={() => saveText(p)}>{p}</button>
      {/each}
    </div>
    {#if text.trim() !== settings.status_text}<button type="submit" class="primary small-btn">Set status</button>{/if}
  </form>
</div>

<style>
  .scrim { position: fixed; inset: 0; z-index: 40; }
  .menu {
    position: absolute; top: 62px; left: 10px; z-index: 41; width: 300px; padding: 8px;
    background: var(--panel); border: 1px solid var(--line); border-radius: 12px; box-shadow: 0 12px 40px rgba(0, 0, 0, 0.2);
    display: flex; flex-direction: column; gap: 6px; animation: pop 0.12s ease-out;
  }
  .choices { display: flex; flex-direction: column; }
  .choices button {
    display: flex; align-items: center; gap: 10px; padding: 8px 10px; border: 0; background: none; border-radius: 8px; text-align: left;
  }
  .choices button:hover { background: var(--bg); }
  .choices .text { flex: 1; display: flex; flex-direction: column; }
  .tick { color: var(--accent-strong); font-weight: 700; }
  .dot { position: static; width: 10px; height: 10px; border: 0; flex: none; }
  .dot.busy { background: var(--err); }
  .dot.away { background: #e5a50a; }
  .note { margin: 0 6px; padding: 8px 10px; border-radius: 8px; background: color-mix(in srgb, #e5a50a 14%, var(--panel)); }
  .say { border-top: 1px solid var(--line); padding: 10px 6px 4px; display: flex; flex-direction: column; gap: 6px; }
  .row { display: flex; gap: 8px; align-items: center; }
  .row input { flex: 1; min-width: 0; }
  .presets { display: flex; flex-wrap: wrap; gap: 5px; }
  .chip { border: 1px solid var(--line); background: var(--panel); border-radius: 999px; padding: 3px 9px; font-size: 12px; }
  .chip:hover { border-color: var(--accent); }
  .chip.sel { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-strong); }
  .small-btn { align-self: flex-end; padding: 5px 12px; }
  @keyframes pop { from { opacity: 0; transform: translateY(-4px); } }
  @media (prefers-reduced-motion: reduce) { .menu { animation: none; } }
</style>
