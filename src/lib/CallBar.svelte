<script lang="ts">
  import { errorText, t } from "$lib/i18n/index.svelte";
  import Avatar from "$lib/Avatar.svelte";
  import { onMount } from "svelte";
  import { elapsed, endHeldCall, hangUp, ringGroupMember, setMuted, setPeerMuted, swapCalls, type CallView } from "$lib/api";

  /**
   * `call`: the call you're talking in (may be null while only a held call is left).
   * `held`: a call you put on hold. `titleOf` names a call (the other person, or the group).
   * `inviteable`: group members (online, not in the call) you can ring into it.
   */
  let {
    call, held, titleOf, nameOf, inviteable = [], onError, onInfo,
  }: {
    call: CallView | null; held: CallView | null; titleOf: (c: CallView) => string; nameOf: (id: string) => string;
    inviteable?: { id: string; name: string }[]; onError: (e: string) => void; onInfo: (msg: string) => void;
  } = $props();

  let now = $state(Date.now());
  onMount(() => {
    const timer = setInterval(() => (now = Date.now()), 500);
    return () => clearInterval(timer);
  });

  let inviteOpen = $state(false);
  let busy = $state(false);

  async function run(f: () => Promise<void>) {
    busy = true;
    try {
      await f();
    } catch (e) {
      onError(errorText(e));
    } finally {
      busy = false;
    }
  }

  async function ring(ids: string[]) {
    inviteOpen = false;
    const results = await Promise.allSettled(ids.map((id) => ringGroupMember(id)));
    const failed = results.flatMap((r, i) => (r.status === "rejected" ? [`${nameOf(ids[i])}: ${errorText(r.reason)}`] : []));
    if (failed.length) onError(failed.join(" · "));
    const ok = ids.filter((_, i) => results[i].status === "fulfilled");
    if (ok.length) onInfo(t("cb.ringing", { names: ok.map(nameOf).join(", ") }));
  }

  /** 1:1 call where the other person put you on hold. */
  const heldByThem = $derived(call && !call.group_id && call.participants.length > 0 && call.participants.every((p) => p.held));

  const statusText = $derived.by(() => {
    void now;
    if (!call) return "";
    switch (call.status) {
      case "calling": return t("cb.calling");
      case "ringing": return call.outgoing ? t("cb.ringingOut") : t("cb.incoming");
      case "connecting": return t("cb.connecting");
      case "active": {
        const time = call.started_ms ? elapsed(call.started_ms) : "";
        if (heldByThem) return `${time} · ${t("cb.heldByThem", { name: nameOf(call.peer_id) })}`;
        if (call.group_id && call.participants.length === 0) return `${time} · ${t("cb.waitingOthers")}`;
        return time;
      }
      default: return "";
    }
  });

  // Rough call quality from loss and round-trip time.
  const quality = $derived.by(() => {
    const s = call?.stats;
    if (!s || heldByThem) return null;
    if (s.loss_pct > 8 || s.rtt_ms > 300) return { label: t("cb.poor"), cls: "poor" };
    if (s.loss_pct > 2 || s.rtt_ms > 150) return { label: t("cb.fair"), cls: "fair" };
    return { label: t("cb.good"), cls: "good" };
  });
  const noMic = $derived(call?.status === "active" && call.stats !== null && !call.stats.mic_ok);
  const level = $derived(!call || call.muted ? 0 : Math.min(1, Math.sqrt(call.stats?.mic_level ?? 0) * 1.4));
  const heldFor = $derived.by(() => {
    void now;
    return held?.started_ms ? elapsed(held.started_ms) : "";
  });
</script>

{#if call}
  <div class="bar fixbar" role="region" aria-label={t("cb.region")}>
    <div class="who grow">
      <span class="pulse" class:live={call.status === "active" && !heldByThem}></span>
      <div>
        <div class="name" dir="auto">{titleOf(call)}</div>
        <div class="small sub">
          {statusText}
          {#if quality}
            · <span class={quality.cls} title={t("cb.qualityTitle", { loss: call.stats!.loss_pct.toFixed(1), rtt: call.stats!.rtt_ms, buf: call.stats!.buffer_ms })}>{quality.label}</span>
          {/if}
        </div>
      </div>
    </div>

    {#if call.group_id && call.participants.length}
      <ul class="people grow" aria-label={t("cb.inCall")}>
        {#each call.participants as p (p.id)}
          <li class:speaking={p.level > 0.05 && !p.held && !p.muted} class:onhold={p.held} class:silenced={p.muted}>
            <button class="chip" onclick={() => run(() => setPeerMuted(p.id, !p.muted))} aria-pressed={p.muted}
              title={`${nameOf(p.id)}${p.held ? ` ${t("cb.onHoldSuffix")}` : ""} · ${p.muted ? t("cb.mutedForYou") : t("cb.clickToMute")}`}>
              <Avatar id={p.id} name={nameOf(p.id)} size={24} ring={p.level > 0.05 && !p.held && !p.muted} />
              <span class="pname" dir="auto">{nameOf(p.id)}</span>
              {#if p.held}<span class="badge" aria-label={t("cb.onHold")}>❚❚</span>{/if}
              {#if p.muted}
                <svg class="mutedicon" viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" aria-label={t("cb.mutedIcon")}><path d="M11 5 6 9H2v6h4l5 4V5zM23 9l-6 6M17 9l6 6" /></svg>
              {/if}
            </button>
          </li>
        {/each}
      </ul>
    {/if}

    {#if noMic}
      <div class="nomic small" title={t("cb.noMicTitle")}>
        <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2"><path d="M3 3l18 18M9 9v3a3 3 0 0 0 5.1 2.1M15 9.3V5a3 3 0 0 0-5.9-.7M19 11a7 7 0 0 1-1.2 3.9M5 11a7 7 0 0 0 11.3 5.5M12 18v3" /></svg>
        {t("cb.noMic")}
      </div>
    {:else if call.status === "active"}
      <div class="meter" title={t("cb.yourMic")} aria-hidden="true"><div style:width={`${level * 100}%`}></div></div>
    {/if}

    <div class="actions">
      {#if call.group_id && call.status === "active"}
        <div class="invite">
          <button class="round" onclick={() => (inviteOpen = !inviteOpen)} aria-expanded={inviteOpen}
            title={t("cb.inviteTitle")} disabled={busy}>
            <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="9" cy="8" r="4" /><path d="M2 21a7 7 0 0 1 14 0M19 8v6M16 11h6" /></svg>
            <span class="sr">{t("cb.invite")}</span>
          </button>
          {#if inviteOpen}
            <div class="menu" role="menu">
              {#if inviteable.length === 0}
                <div class="muted small empty">{t("cb.everyoneIn")}</div>
              {:else}
                {#each inviteable as m (m.id)}
                  <button role="menuitem" onclick={() => ring([m.id])}>
                    <Avatar id={m.id} name={m.name} size={22} />
                    <span class="mname" dir="auto">{m.name}</span>
                    <span class="ring small">{t("cb.ring")}</span>
                  </button>
                {/each}
                {#if inviteable.length > 1}
                  <button role="menuitem" class="all" onclick={() => ring(inviteable.map((m) => m.id))}>{t("cb.ringAll")}</button>
                {/if}
              {/if}
            </div>
          {/if}
        </div>
      {/if}
      {#if !call.group_id && call.participants.length === 1 && call.status === "active"}
        {@const p = call.participants[0]}
        <button class="round" class:on={p.muted} onclick={() => run(() => setPeerMuted(p.id, !p.muted))} aria-pressed={p.muted}
          title={p.muted ? t("cb.hear", { name: nameOf(p.id) }) : t("cb.muteLong", { name: nameOf(p.id) })}>
          {#if p.muted}
            <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2"><path d="M11 5 6 9H2v6h4l5 4V5zM23 9l-6 6M17 9l6 6" /></svg>
          {:else}
            <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2"><path d="M11 5 6 9H2v6h4l5 4V5zM15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14" /></svg>
          {/if}
          <span class="sr">{p.muted ? t("cb.hear", { name: nameOf(p.id) }) : t("cb.mutePerson", { name: nameOf(p.id) })}</span>
        </button>
      {/if}
      {#if !noMic && (call.status === "active" || call.status === "connecting")}
        <button class="round" class:on={call.muted} onclick={() => setMuted(!call.muted)}
          aria-pressed={call.muted} title={call.muted ? t("cb.unmute") : t("cb.mute")}>
          {#if call.muted}
            <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2"><path d="M3 3l18 18M9 9v3a3 3 0 0 0 5.1 2.1M15 9.3V5a3 3 0 0 0-5.9-.7M19 11a7 7 0 0 1-1.2 3.9M5 11a7 7 0 0 0 11.3 5.5M12 18v3" /></svg>
          {:else}
            <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2"><rect x="9" y="2" width="6" height="12" rx="3" /><path d="M5 11a7 7 0 0 0 14 0M12 18v3" /></svg>
          {/if}
          <span class="sr">{call.muted ? t("cb.unmute") : t("cb.mute")}</span>
        </button>
      {/if}
      <button class="round end" onclick={hangUp} title={held ? t("cb.hangUpHeld") : t("cb.hangUp")}>
        <svg viewBox="0 0 24 24" width="18" height="18" fill="currentColor"><path d="M12 9c-3.2 0-6.2.9-8.6 2.6-.6.4-.8 1.2-.5 1.9l1.1 2.2c.3.6 1 .9 1.7.7l2.6-.9c.6-.2 1-.8.9-1.4l-.2-1.6c2-.6 4-.6 6 0l-.2 1.6c-.1.6.3 1.2.9 1.4l2.6.9c.7.2 1.4-.1 1.7-.7l1.1-2.2c.3-.7.1-1.5-.5-1.9C18.2 9.9 15.2 9 12 9z" /></svg>
        <span class="sr">{t("cb.hangUp")}</span>
      </button>
    </div>
  </div>
{/if}

{#if held}
  <div class="heldbar fixbar" role="region" aria-label={t("cb.heldRegion")}>
    <span class="pause" aria-hidden="true">❚❚</span>
    <span class="small grow"><strong>{t("cb.heldLabel")}</strong> · <bdi>{titleOf(held)}</bdi>{heldFor ? ` · ${heldFor}` : ""}</span>
    <button class="ghost small" disabled={busy} onclick={() => run(swapCalls)}>{call ? t("cb.switch") : t("cb.resume")}</button>
    <button class="ghost small danger" disabled={busy} onclick={() => run(endHeldCall)}>{held.group_id ? t("cb.leave") : t("cb.end")}</button>
  </div>
{/if}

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
  .nomic {
    display: flex; align-items: center; gap: 6px; padding: 4px 10px; border-radius: 999px; white-space: nowrap;
    background: color-mix(in srgb, #b7791f 14%, var(--panel)); color: #b7791f;
  }
  .actions { display: flex; gap: 8px; }
  .people { list-style: none; display: flex; gap: 10px; margin: 0; padding: 0; overflow-x: auto; max-width: 45%; }
  .people li { display: flex; align-items: center; gap: 5px; font-size: 12.5px; }
  .people li.onhold { opacity: 0.55; }
  .people .chip { display: flex; align-items: center; gap: 5px; padding: 0; border: 0; background: none; color: inherit; font: inherit; cursor: pointer; }
  .people li.silenced .pname { text-decoration: line-through; opacity: 0.7; }
  .mutedicon { color: #d64545; }
  .badge { font-size: 9px; color: var(--muted); }
  .pname { white-space: nowrap; max-width: 90px; overflow: hidden; text-overflow: ellipsis; }
  .round {
    width: 38px; height: 38px; border-radius: 50%; border: 1px solid var(--line); background: var(--panel);
    display: grid; place-items: center;
  }
  .round.on { background: var(--text); color: var(--panel); border-color: var(--text); }
  .round.end { background: #d64545; border-color: #d64545; color: #fff; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }

  .invite { position: relative; }
  .menu {
    position: absolute; inset-inline-end: 0; top: 44px; z-index: 40; width: 230px; padding: 6px; border-radius: 12px;
    background: var(--panel); border: 1px solid var(--line); box-shadow: 0 12px 30px rgba(0, 0, 0, 0.2);
    display: flex; flex-direction: column; gap: 2px;
  }
  .menu button {
    display: flex; align-items: center; gap: 8px; width: 100%; padding: 7px 8px; border: 0; border-radius: 8px;
    background: none; text-align: start; color: var(--text);
  }
  .menu button:hover { background: var(--line); }
  .menu .mname { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .menu .ring { color: var(--ok); font-weight: 600; }
  .menu .all { justify-content: center; font-weight: 600; color: var(--ok); border-top: 1px solid var(--line); border-radius: 0 0 8px 8px; }
  .menu .empty { padding: 8px; }

  .heldbar {
    display: flex; align-items: center; gap: 10px; padding: 6px 20px;
    background: color-mix(in srgb, #b7791f 10%, var(--panel)); border-bottom: 1px solid var(--line);
  }
  .heldbar .pause { font-size: 10px; color: #b7791f; }
  .heldbar .danger { color: var(--err); }
</style>
