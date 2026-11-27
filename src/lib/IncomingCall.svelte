<script lang="ts">
  import { onMount } from "svelte";
  import { acceptCall, declineCall } from "$lib/api";

  /** `groupName` set: someone started a call in that group. */
  let { peerName, groupName = null, onError }: { peerName: string; groupName?: string | null; onError: (e: string) => void } = $props();
  let busy = $state(false);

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

  // A soft two-tone ring made with Web Audio (no sound files, works offline).
  onMount(() => {
    let ctx: AudioContext | null = null;
    let timer: ReturnType<typeof setInterval> | undefined;
    try {
      ctx = new AudioContext();
      const ring = () => {
        if (!ctx) return;
        const t0 = ctx.currentTime;
        for (const [i, f] of [660, 880].entries()) {
          const o = ctx.createOscillator();
          const g = ctx.createGain();
          o.frequency.value = f;
          g.gain.setValueAtTime(0, t0 + i * 0.25);
          g.gain.linearRampToValueAtTime(0.15, t0 + i * 0.25 + 0.03);
          g.gain.linearRampToValueAtTime(0, t0 + i * 0.25 + 0.22);
          o.connect(g).connect(ctx.destination);
          o.start(t0 + i * 0.25);
          o.stop(t0 + i * 0.25 + 0.25);
        }
      };
      ring();
      timer = setInterval(ring, 2000);
    } catch {
      // No audio for the ringtone; the dialog still shows.
    }
    return () => {
      clearInterval(timer);
      ctx?.close();
    };
  });
</script>

<div class="backdrop">
  <div class="dialog" role="alertdialog" aria-labelledby="incoming-title">
    {#if groupName}
      <div class="avatar big group">{groupName.slice(0, 1).toUpperCase()}</div>
      <h2 id="incoming-title">{groupName}</h2>
      <p class="muted">{peerName} started a group call</p>
    {:else}
      <div class="avatar big">{peerName.slice(0, 1).toUpperCase()}</div>
      <h2 id="incoming-title">{peerName}</h2>
      <p class="muted">is calling you</p>
    {/if}
    <div class="buttons">
      <button class="decline" disabled={busy} onclick={() => run(declineCall)}>{groupName ? "Not now" : "Decline"}</button>
      <button class="accept" disabled={busy} onclick={() => run(acceptCall)}>{groupName ? "Join" : "Answer"}</button>
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed; inset: 0; z-index: 50; display: grid; place-items: center;
    background: color-mix(in srgb, #000 45%, transparent);
  }
  .dialog {
    width: 300px; padding: 28px 24px 22px; border-radius: 18px; text-align: center;
    background: var(--panel); border: 1px solid var(--line); box-shadow: 0 20px 60px rgba(0, 0, 0, 0.3);
    display: flex; flex-direction: column; align-items: center;
  }
  .avatar.big { width: 64px; height: 64px; font-size: 26px; margin-bottom: 12px; }
  .avatar.group { border-radius: 18px; }
  h2 { margin: 0; }
  p { margin: 4px 0 20px; }
  .buttons { display: flex; gap: 12px; width: 100%; }
  .buttons button { flex: 1; padding: 10px; border-radius: 10px; border: 0; font-weight: 600; color: #fff; }
  .accept { background: var(--ok); }
  .decline { background: #d64545; }
  button:disabled { opacity: 0.6; }
</style>
