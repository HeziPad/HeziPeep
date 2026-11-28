<script lang="ts">
  import { onMount } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { fmtMbps, onShare, screenFrame, statRates, watchShare, watchStats, type StreamStats } from "$lib/api";

  const id = new URLSearchParams(location.search).get("id") ?? "";

  let canvas: HTMLCanvasElement | undefined = $state();
  let status = $state<"connecting" | "live" | "interrupted" | "ended">("connecting");
  let message = $state("");
  let size = $state("");
  let fps = $state(0);
  let mbps = $state(0);
  /** Where the time goes: received/decoded per second, decode and fetch times. */
  let detail = $state("");
  let showInfo = $state(false);
  let hideTimer: ReturnType<typeof setTimeout> | undefined;

  const VS = `#version 300 es
    in vec2 pos; out vec2 uv;
    void main() { uv = vec2((pos.x + 1.0) * 0.5, (1.0 - pos.y) * 0.5); gl_Position = vec4(pos, 0.0, 1.0); }`;
  // BT.601 limited range YUV → RGB (matches the sender's conversion).
  const FS = `#version 300 es
    precision mediump float;
    in vec2 uv; out vec4 color;
    uniform sampler2D ty, tu, tv;
    void main() {
      float y = 1.1644 * (texture(ty, uv).r - 0.0627);
      float u = texture(tu, uv).r - 0.502;
      float v = texture(tv, uv).r - 0.502;
      color = vec4(y + 1.596 * v, y - 0.392 * u - 0.813 * v, y + 2.017 * u, 1.0);
    }`;

  function setup(gl: WebGL2RenderingContext) {
    const sh = (type: number, src: string) => {
      const s = gl.createShader(type)!;
      gl.shaderSource(s, src);
      gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s) ?? "shader");
      return s;
    };
    const prog = gl.createProgram()!;
    gl.attachShader(prog, sh(gl.VERTEX_SHADER, VS));
    gl.attachShader(prog, sh(gl.FRAGMENT_SHADER, FS));
    gl.linkProgram(prog);
    gl.useProgram(prog);
    const buf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buf);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    const loc = gl.getAttribLocation(prog, "pos");
    gl.enableVertexAttribArray(loc);
    gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    const textures = ["ty", "tu", "tv"].map((name, i) => {
      const t = gl.createTexture()!;
      gl.activeTexture(gl.TEXTURE0 + i);
      gl.bindTexture(gl.TEXTURE_2D, t);
      for (const p of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(gl.TEXTURE_2D, p, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      gl.uniform1i(gl.getUniformLocation(prog, name), i);
      return t;
    });
    return textures;
  }

  function draw(gl: WebGL2RenderingContext, tex: WebGLTexture[], buf: ArrayBuffer) {
    const head = new DataView(buf, 0, 12);
    const w = head.getUint32(4, true);
    const h = head.getUint32(8, true);
    const cw = Math.ceil(w / 2);
    const ch = Math.ceil(h / 2);
    const planes = [
      new Uint8Array(buf, 12, w * h),
      new Uint8Array(buf, 12 + w * h, cw * ch),
      new Uint8Array(buf, 12 + w * h + cw * ch, cw * ch),
    ];
    if (canvas!.width !== w || canvas!.height !== h) {
      canvas!.width = w;
      canvas!.height = h;
      size = `${w}×${h}`;
    }
    gl.viewport(0, 0, w, h);
    planes.forEach((p, i) => {
      gl.activeTexture(gl.TEXTURE0 + i);
      gl.bindTexture(gl.TEXTURE_2D, tex[i]);
      const [pw, ph] = i === 0 ? [w, h] : [cw, ch];
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.R8, pw, ph, 0, gl.RED, gl.UNSIGNED_BYTE, p);
    });
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  }

  async function toggleFullscreen() {
    const w = getCurrentWindow();
    await w.setFullscreen(!(await w.isFullscreen()));
  }

  function poke() {
    showInfo = true;
    clearTimeout(hideTimer);
    hideTimer = setTimeout(() => (showInfo = false), 2500);
  }

  async function reconnect() {
    status = "connecting";
    message = "";
    try {
      await watchShare(id);
    } catch (e) {
      status = "ended";
      message = String(e);
    }
  }

  onMount(() => {
    const gl = canvas!.getContext("webgl2", { antialias: false, alpha: false });
    if (!gl) {
      status = "ended";
      message = "This system can't display the shared screen (WebGL2 is unavailable).";
      return;
    }
    const tex = setup(gl);
    let alive = true;
    let seq = 0;
    let frames = 0;
    let fetchMs = 0;
    let busy = false;

    const tick = async () => {
      if (!alive) return;
      if (!busy) {
        busy = true;
        try {
          const t0 = performance.now();
          const buf = await screenFrame(id, seq);
          if (buf.byteLength > 12) {
            fetchMs += performance.now() - t0;
            seq = new DataView(buf, 0, 4).getUint32(0, true);
            draw(gl, tex, buf);
            frames++;
            if (status !== "live") status = "live";
          }
        } catch {
          // window closing
        }
        busy = false;
      }
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
    let prev: StreamStats | null = null;
    let prevAt = 0;
    const fpsTimer = setInterval(() => {
      const shown = frames;
      const fetch = shown ? fetchMs / shown : 0;
      fps = shown;
      frames = 0;
      fetchMs = 0;
      watchStats(id).then((s) => {
        const now = performance.now();
        if (s && prev) {
          const r = statRates(prev, s, (now - prevAt) / 1000);
          mbps = r.mbps;
          detail = `received ${r.fpsIn} fps · decoded ${r.fpsOut} fps (${r.busyMs.toFixed(0)} ms) · shown ${shown} fps (fetch ${fetch.toFixed(0)} ms)`
            + (r.dropped ? ` · ${r.dropped} dropped/s (decoder behind)` : "");
        }
        prev = s;
        prevAt = now;
      }).catch(() => {});
    }, 1000);

    let unlisten: (() => void) | undefined;
    onShare((s) => {
      if (s.id !== id) return;
      if (s.status === "ended") {
        status = "ended";
        message = s.reason ?? "Sharing ended.";
      } else if (s.status === "offered" && s.reason) {
        status = "interrupted";
        message = s.reason;
      }
    }).then((u) => (unlisten = u));

    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") getCurrentWindow().setFullscreen(false);
      if (e.key === "f" || e.key === "F11") {
        e.preventDefault();
        toggleFullscreen();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      alive = false;
      clearInterval(fpsTimer);
      unlisten?.();
      window.removeEventListener("keydown", onKey);
    };
  });
</script>

<div class="stage" role="presentation" onmousemove={poke} ondblclick={toggleFullscreen}>
  <canvas bind:this={canvas} class:hidden={status !== "live"}></canvas>

  {#if status !== "live"}
    <div class="overlay">
      {#if status === "connecting"}
        <div class="spinner" aria-hidden="true"></div>
        <p>Connecting to the shared screen…</p>
      {:else if status === "interrupted"}
        <p>{message}</p>
        <button onclick={reconnect}>Reconnect</button>
      {:else}
        <p>{message}</p>
        <button onclick={() => getCurrentWindow().close()}>Close</button>
      {/if}
    </div>
  {/if}

  {#if status === "live"}
    <div class="bar" class:show={showInfo}>
      <span>{size} · {fps} fps · {fmtMbps(mbps)} Mbit/s{#if detail}<small class="detail">{detail}</small>{/if}</span>
      <button onclick={toggleFullscreen} title="Full screen (F)">Full screen</button>
    </div>
  {/if}
</div>

<style>
  :global(body) { margin: 0; background: #0d0f12; color: #e7e9ec; font-family: system-ui, -apple-system, "Segoe UI", Ubuntu, sans-serif; font-size: 14px; overflow: hidden; }
  .stage { position: fixed; inset: 0; display: grid; place-items: center; }
  .detail { display: block; opacity: 0.7; font-size: 12px; font-variant-numeric: tabular-nums; }
  canvas { width: 100%; height: 100%; object-fit: contain; display: block; }
  canvas.hidden { visibility: hidden; position: absolute; }
  .overlay { position: absolute; display: flex; flex-direction: column; align-items: center; gap: 12px; text-align: center; padding: 20px; }
  .overlay p { margin: 0; color: #c4c9d0; }
  button { font: inherit; color: #fff; background: rgba(255, 255, 255, 0.14); border: 1px solid rgba(255, 255, 255, 0.2); border-radius: 8px; padding: 6px 14px; cursor: pointer; }
  button:hover { background: rgba(255, 255, 255, 0.22); }
  .bar {
    position: absolute; top: 12px; right: 12px; display: flex; gap: 10px; align-items: center;
    background: rgba(0, 0, 0, 0.55); padding: 6px 8px 6px 12px; border-radius: 10px; font-size: 12px;
    opacity: 0; transition: opacity 0.2s;
  }
  .bar.show { opacity: 1; }
  .spinner { width: 26px; height: 26px; border: 3px solid rgba(255, 255, 255, 0.2); border-top-color: #fff; border-radius: 50%; animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (prefers-reduced-motion: reduce) { .spinner { animation: none; } }
</style>
