<script lang="ts">
  import Avatar from "$lib/Avatar.svelte";
  import { onMount } from "svelte";
  import { acceptCall, declineCall } from "$lib/api";

  /**
   * `groupName` set: someone started (or invited you to) a call in that group.
   * `inCall`: you're already talking in a call, so answering holds or ends it;
   * `hasHeld`: another call is already on hold (so this one can't be held too).
   * `quiet`: do not disturb — no ring sound.
   */
  let {
    peerId, groupId = null, peerName, groupName = null, inCall = false, hasHeld = false, quiet = false, onError,
  }: {
    peerId: string; groupId?: string | null; peerName: string; groupName?: string | null; inCall?: boolean; hasHeld?: boolean; quiet?: boolean;
    onError: (e: string) => void;
  } = $props();
  let busy = $state(false);
  let silenced = $state(false);

  async function run(f: () => Promise<void>) {
    busy = true;
    try {
      await f();
    } catch (e) {
      onError(String(e));
    } finally {
      busy = false;
    }
  }

  // A soft two-tone ring made with Web Audio (no sound files, works offline). During a
  // call it's a quiet "call waiting" beep instead, so it doesn't drown out the call.
  let stopRing = () => {};
  onMount(() => {
    if (quiet) return;
    let ctx: AudioContext | null = null;
    let timer: ReturnType<typeof setInterval> | undefined;
    try {
      ctx = new AudioContext();
      const tones = inCall ? [520] : [660, 880];
      const peak = inCall ? 0.05 : 0.15;
      const ring = () => {
        if (!ctx) return;
        const t0 = ctx.currentTime;
        for (const [i, f] of tones.entries()) {
          const o = ctx.createOscillator();
          const g = ctx.createGain();
          o.frequency.value = f;
          g.gain.setValueAtTime(0, t0 + i * 0.25);
          g.gain.linearRampToValueAtTime(peak, t0 + i * 0.25 + 0.03);
          g.gain.linearRampToValueAtTime(0, t0 + i * 0.25 + 0.22);
          o.connect(g).connect(ctx.destination);
          o.start(t0 + i * 0.25);
          o.stop(t0 + i * 0.25 + 0.25);
        }
      };
      ring();
      timer = setInterval(ring, inCall ? 3000 : 2000);
    } catch {
      // No audio for the ringtone; the dialog still shows.
    }
    stopRing = () => {
      clearInterval(timer);
      ctx?.close().catch(() => {});
      ctx = null;
    };
    return () => stopRing();
  });

  function silence() {
    silenced = true;
    stopRing();
  }

  const title = $derived(groupName ?? peerName);
  const subtitle = $derived(groupName ? `${peerName} is calling the group` : "is calling you");
</script>

{#snippet bell()}
  {#if !quiet}
    <button class="bell" onclick={silence} disabled={silenced} title={silenced ? "Ringing silenced" : "Silence the ringing"}
      aria-label={silenced ? "Ringing silenced" : "Silence the ringing"}>
      <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
        <path d="M6 8a6 6 0 0 1 9.3-5M18 8c0 7 3 9 3 9H7M13.7 21a2 2 0 0 1-3.4 0M3 3l18 18" />
      </svg>
    </button>
  {/if}
{/snippet}

{#if inCall}
  <!-- Call waiting: a card in the corner; the current call stays usable. -->
  <div class="card" role="alertdialog" aria-labelledby="incoming-title">
    <div class="row">
      <Avatar id={groupId ?? peerId} name={title} group={!!groupId} />
      <div class="text">
        <div id="incoming-title" class="name">{title}</div>
        <div class="muted small">{subtitle}{quiet ? " · do not disturb" : ""}</div>
      </div>
      {@render bell()}
    </div>
    <div class="buttons">
      <button class="decline" disabled={busy} onclick={() => run(declineCall)}>{groupName ? "Not now" : "Decline"}</button>
      {#if !hasHeld}
        <button class="accept" disabled={busy} onclick={() => run(() => acceptCall("hold"))}
          title="Put your current call on hold and answer">Hold &amp; answer</button>
      {/if}
      <button class="accept alt" disabled={busy} onclick={() => run(() => acceptCall("end"))}
        title="Hang up your current call and answer">End &amp; answer</button>
    </div>
  </div>
{:else}
  <div class="backdrop">
    <div class="dialog" role="alertdialog" aria-labelledby="incoming-title">
      <div class="corner">{@render bell()}</div>
      <div class="big"><Avatar id={groupId ?? peerId} name={title} group={!!groupId} size={72} /></div>
      <h2 id="incoming-title">{title}</h2>
      <p class="muted">{subtitle}</p>
      {#if quiet}<p class="muted small dnd">Do not disturb is on</p>{/if}
      <div class="buttons">
        <button class="decline" disabled={busy} onclick={() => run(declineCall)}>{groupName ? "Not now" : "Decline"}</button>
        <button class="accept" disabled={busy} onclick={() => run(() => acceptCall())}>{groupName ? "Join" : "Answer"}</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .backdrop {
    position: fixed; inset: 0; z-index: 50; display: grid; place-items: center;
    background: color-mix(in srgb, #000 45%, transparent);
  }
  .dialog {
    position: relative;
    width: 300px; padding: 28px 24px 22px; border-radius: 18px; text-align: center;
    background: var(--panel); border: 1px solid var(--line); box-shadow: 0 20px 60px rgba(0, 0, 0, 0.3);
    display: flex; flex-direction: column; align-items: center;
  }
  .corner { position: absolute; top: 10px; right: 10px; }
  .big { margin-bottom: 12px; display: grid; justify-content: center; }
  h2 { margin: 0; }
  p { margin: 4px 0 20px; }
  p.dnd { margin: -14px 0 18px; }
  .buttons { display: flex; gap: 8px; width: 100%; }
  .buttons button { flex: 1; padding: 10px 8px; border-radius: 10px; border: 0; font-weight: 600; color: #fff; }
  .accept { background: var(--ok); }
  .accept.alt { background: color-mix(in srgb, var(--ok) 70%, #000); }
  .decline { background: #d64545; }
  button:disabled { opacity: 0.6; }
  .bell {
    border: 0; background: none; padding: 6px; border-radius: 8px; color: var(--muted); display: grid;
  }
  .bell:hover:not(:disabled) { background: var(--line); color: var(--text); }

  .card {
    position: fixed; right: 20px; bottom: 20px; z-index: 50; width: 340px; padding: 14px;
    border-radius: 14px; background: var(--panel); border: 1px solid var(--line);
    box-shadow: 0 12px 40px rgba(0, 0, 0, 0.25); display: flex; flex-direction: column; gap: 12px;
  }
  .row { display: flex; align-items: center; gap: 10px; }
  .row .text { flex: 1; min-width: 0; }
  .name { font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .card .buttons button { font-size: 13px; padding: 8px 6px; }
</style>
