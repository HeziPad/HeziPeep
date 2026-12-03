<script lang="ts">
  import { onMount } from "svelte";

  let { file, onDone, onCancel }: { file: File; onDone: (jpeg: Uint8Array) => void; onCancel: () => void } = $props();

  const VIEW = 240;
  const OUT = 256;
  let canvas = $state<HTMLCanvasElement>();
  let image = $state<HTMLImageElement | null>(null);
  let error = $state("");
  let zoom = $state(1);
  let x = $state(0);
  let y = $state(0);
  let drag: { px: number; py: number; x: number; y: number } | null = null;

  /** Scale that makes the image just cover the circle. */
  const base = $derived(image ? Math.max(VIEW / image.naturalWidth, VIEW / image.naturalHeight) : 1);

  /** Keep the image covering the whole square. */
  function clamp() {
    if (!image) return;
    const s = base * zoom;
    const mx = Math.max(0, (image.naturalWidth * s - VIEW) / 2);
    const my = Math.max(0, (image.naturalHeight * s - VIEW) / 2);
    x = Math.min(mx, Math.max(-mx, x));
    y = Math.min(my, Math.max(-my, y));
  }

  function draw(ctx: CanvasRenderingContext2D, size: number) {
    if (!image) return;
    const k = size / VIEW;
    const s = base * zoom * k;
    const w = image.naturalWidth * s;
    const h = image.naturalHeight * s;
    ctx.fillStyle = "#fff";
    ctx.fillRect(0, 0, size, size);
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(image, size / 2 - w / 2 + x * k, size / 2 - h / 2 + y * k, w, h);
  }

  $effect(() => {
    void [zoom, x, y, image];
    const ctx = canvas?.getContext("2d");
    if (ctx) draw(ctx, VIEW * devicePixelRatio);
  });

  function down(e: PointerEvent) {
    drag = { px: e.clientX, py: e.clientY, x, y };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function move(e: PointerEvent) {
    if (!drag) return;
    x = drag.x + e.clientX - drag.px;
    y = drag.y + e.clientY - drag.py;
    clamp();
  }
  function wheel(e: WheelEvent) {
    e.preventDefault();
    zoom = Math.min(4, Math.max(1, zoom * (e.deltaY < 0 ? 1.1 : 1 / 1.1)));
    clamp();
  }
  function key(e: KeyboardEvent) {
    const step = e.shiftKey ? 20 : 5;
    if (e.key === "ArrowLeft") x += step;
    else if (e.key === "ArrowRight") x -= step;
    else if (e.key === "ArrowUp") y += step;
    else if (e.key === "ArrowDown") y -= step;
    else if (e.key === "+" || e.key === "=") zoom = Math.min(4, zoom * 1.1);
    else if (e.key === "-") zoom = Math.max(1, zoom / 1.1);
    else return;
    e.preventDefault();
    clamp();
  }

  async function done() {
    const out = document.createElement("canvas");
    out.width = out.height = OUT;
    draw(out.getContext("2d")!, OUT);
    // Lower the quality until it fits comfortably (the limit is 128 KB).
    for (const q of [0.88, 0.75, 0.6]) {
      const blob = await new Promise<Blob | null>((r) => out.toBlob(r, "image/jpeg", q));
      if (blob && blob.size < 100_000) return onDone(new Uint8Array(await blob.arrayBuffer()));
    }
    error = "That picture couldn't be made small enough.";
  }

  onMount(() => {
    const url = URL.createObjectURL(file);
    const im = new Image();
    im.onload = () => (image = im);
    im.onerror = () => (error = "That file isn't a picture HeziPeep can open.");
    im.src = url;
    return () => URL.revokeObjectURL(url);
  });
</script>

<div class="cropper">
  {#if error}
    <p class="error">{error}</p>
  {:else}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
    <div class="frame" style:width="{VIEW}px" style:height="{VIEW}px" tabindex="0" role="application"
      aria-label="Move the picture with the mouse or arrow keys; zoom with the wheel or + and -"
      onpointerdown={down} onpointermove={move} onpointerup={() => (drag = null)} onwheel={wheel} onkeydown={key}>
      <canvas bind:this={canvas} width={VIEW * devicePixelRatio} height={VIEW * devicePixelRatio}
        style:width="{VIEW}px" style:height="{VIEW}px"></canvas>
      <div class="mask"></div>
    </div>
    <label class="zoom">
      <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2"><circle cx="11" cy="11" r="7" /><path d="M8 11h6" /></svg>
      <input type="range" min="1" max="4" step="0.01" bind:value={zoom} oninput={clamp} aria-label="Zoom" />
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"><circle cx="11" cy="11" r="7" /><path d="M8 11h6M11 8v6" /></svg>
    </label>
    <p class="muted small">Drag to move, scroll to zoom.</p>
  {/if}
  <div class="buttons">
    <button type="button" class="ghost" onclick={onCancel}>Cancel</button>
    {#if !error}<button type="button" class="primary" onclick={done} disabled={!image}>Use this picture</button>{/if}
  </div>
</div>

<style>
  .cropper { display: flex; flex-direction: column; align-items: center; gap: 10px; }
  .frame { position: relative; border-radius: 12px; overflow: hidden; cursor: grab; touch-action: none; background: var(--bg); }
  .frame:active { cursor: grabbing; }
  .mask {
    position: absolute; inset: 0; pointer-events: none; border-radius: 50%;
    box-shadow: 0 0 0 200px rgba(0, 0, 0, 0.45); outline: 2px solid rgba(255, 255, 255, 0.85);
  }
  .zoom { display: flex; align-items: center; gap: 8px; color: var(--muted); }
  .zoom input { width: 170px; padding: 0; }
  .buttons { display: flex; gap: 8px; }
  p { margin: 0; }
  .error { color: var(--err); }
</style>
