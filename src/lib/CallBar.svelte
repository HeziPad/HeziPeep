<script lang="ts">
  import { onMount } from "svelte";
  import { elapsed, hangUp, setMuted, type CallView } from "$lib/api";

  /** `peerName` is the title: the other person, or the group's name. */
  let { call, peerName, nameOf }: { call: CallView; peerName: string; nameOf: (id: string) => string } = $props();

  let now = $state(Date.now());
  onMount(() => {
    const t = setInterval(() => (now = Date.now()), 500);
    return () => clearInterval(t);
  });

  const statusText = $derived.by(() => {
    void now;
    switch (call.status) {
      case "calling": return "Calling…";
      case "ringing": return call.outgoing ? "Ringing…" : "Incoming call";
      case "connecting": return "Connecting…";
      case "active": {
        const t = call.started_ms ? elapsed(call.started_ms) : "";
        if (call.group_id && call.participants.length === 0) return `${t} · Waiting for others to join`;
        return t;
      }
      default: return "";
    }
  });

  // Rough call quality from loss and round-trip time.
  const quality = $derived.by(() => {
    const s = call.stats;
    if (!s) return null;
    if (s.loss_pct > 8 || s.rtt_ms > 300) return { label: "Poor connection", cls: "poor" };
    if (s.loss_pct > 2 || s.rtt_ms > 150) return { label: "Fair connection", cls: "fair" };
    return { label: "Good connection", cls: "good" };
  });
  const level = $derived(call.muted ? 0 : Math.min(1, Math.sqrt(call.stats?.mic_level ?? 0) * 1.4));
</script>

<div class="bar" role="region" aria-label="Call">
  <div class="who">
    <span class="pulse" class:live={call.status === "active"}></span>
    <div>
      <div class="name">{peerName}</div>
      <div class="small sub">
        {statusText}
        {#if quality}
          · <span class={quality.cls} title={`Loss ${call.stats!.loss_pct.toFixed(1)}% · ${call.stats!.rtt_ms} ms round trip · ${call.stats!.buffer_ms} ms buffered`}>{quality.label}</span>
        {/if}
      </div>
    </div>
  </div>

  {#if call.group_id && call.participants.length}
    <ul class="people" aria-label="In the call">
      {#each call.participants as p (p.id)}
        <li class:speaking={p.level > 0.05} title={nameOf(p.id)}>
          <span class="avatar sm">{nameOf(p.id).slice(0, 1).toUpperCase()}</span>
          <span class="pname">{nameOf(p.id)}</span>
        </li>
      {/each}
    </ul>
  {/if}

  {#if call.status === "active"}
    <div class="meter" title="Your microphone" aria-hidden="true"><div style:width={`${level * 100}%`}></div></div>
  {/if}

  <div class="actions">
    {#if call.status === "active" || call.status === "connecting"}
      <button class="round" class:on={call.muted} onclick={() => setMuted(!call.muted)}
        aria-pressed={call.muted} title={call.muted ? "Unmute" : "Mute"}>
        {#if call.muted}
          <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2"><path d="M3 3l18 18M9 9v3a3 3 0 0 0 5.1 2.1M15 9.3V5a3 3 0 0 0-5.9-.7M19 11a7 7 0 0 1-1.2 3.9M5 11a7 7 0 0 0 11.3 5.5M12 18v3" /></svg>
        {:else}
          <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2"><rect x="9" y="2" width="6" height="12" rx="3" /><path d="M5 11a7 7 0 0 0 14 0M12 18v3" /></svg>
        {/if}
        <span class="sr">{call.muted ? "Unmute" : "Mute"}</span>
      </button>
    {/if}
    <button class="round end" onclick={hangUp} title="Hang up">
      <svg viewBox="0 0 24 24" width="18" height="18" fill="currentColor"><path d="M12 9c-3.2 0-6.2.9-8.6 2.6-.6.4-.8 1.2-.5 1.9l1.1 2.2c.3.6 1 .9 1.7.7l2.6-.9c.6-.2 1-.8.9-1.4l-.2-1.6c2-.6 4-.6 6 0l-.2 1.6c-.1.6.3 1.2.9 1.4l2.6.9c.7.2 1.4-.1 1.7-.7l1.1-2.2c.3-.7.1-1.5-.5-1.9C18.2 9.9 15.2 9 12 9z" /></svg>
      <span class="sr">Hang up</span>
    </button>
  </div>
</div>

<style>
  .bar {
    display: flex; align-items: center; gap: 16px; padding: 10px 20px;
    background: color-mix(in srgb, var(--ok) 12%, var(--panel)); border-bottom: 1px solid var(--line);
  }
  .who { display: flex; align-items: center; gap: 10px; flex: 1; min-width: 0; }
  .name { font-weight: 600; }
  .sub { color: var(--muted); }
  .good { color: var(--ok); }
  .fair { color: #b7791f; }
  .poor { color: var(--err); }
  .pulse { width: 10px; height: 10px; border-radius: 50%; background: var(--muted); flex: none; }
  .pulse.live { background: var(--ok); animation: beat 1.6s ease-in-out infinite; }
  @keyframes beat { 50% { opacity: 0.35; } }
  @media (prefers-reduced-motion: reduce) { .pulse.live { animation: none; } }
  .meter { width: 90px; height: 6px; border-radius: 999px; background: var(--line); overflow: hidden; }
  .meter div { height: 100%; background: var(--ok); transition: width 0.15s linear; }
  .actions { display: flex; gap: 8px; }
  .people { list-style: none; display: flex; gap: 10px; margin: 0; padding: 0; overflow-x: auto; max-width: 45%; }
  .people li { display: flex; align-items: center; gap: 5px; font-size: 12.5px; }
  .people .avatar.sm { width: 24px; height: 24px; font-size: 11px; box-shadow: 0 0 0 2px transparent; transition: box-shadow 0.15s; }
  .people li.speaking .avatar.sm { box-shadow: 0 0 0 2px var(--ok); }
  .pname { white-space: nowrap; max-width: 90px; overflow: hidden; text-overflow: ellipsis; }
  .round {
    width: 38px; height: 38px; border-radius: 50%; border: 1px solid var(--line); background: var(--panel);
    display: grid; place-items: center;
  }
  .round.on { background: var(--text); color: var(--panel); border-color: var(--text); }
  .round.end { background: #d64545; border-color: #d64545; color: #fff; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
</style>
