<script lang="ts">
  import { onMount } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { fmtMbps, onShare, screenFrame, screenPackets, setWatchPackets, setWatchVolume, statRates, watchShare, watchStats, type StreamStats } from "$lib/api";

  const id = new URLSearchParams(location.search).get("id") ?? "";

  let canvas: HTMLCanvasElement | undefined = $state();
  /** Shows pictures the window decodes itself; `canvas` (WebGL) shows the app's. */
  let canvas2d: HTMLCanvasElement | undefined = $state();
  let ctx2d: CanvasRenderingContext2D | null = null;
  let inWindow = $state(false);
  let status = $state<"connecting" | "live" | "interrupted" | "ended">("connecting");
  let message = $state("");
  let size = $state("");
  let fps = $state(0);
  let mbps = $state(0);
  // The share's sound: shown when the sharer shares it. Volume is remembered.
  let hasSound = $state(false);
  let volume = $state(Number(localStorage.getItem("watchVolume") ?? "1"));
  let soundMuted = $state(localStorage.getItem("watchMuted") === "1");
  $effect(() => {
    localStorage.setItem("watchVolume", String(volume));
    localStorage.setItem("watchMuted", soundMuted ? "1" : "0");
    setWatchVolume(id, soundMuted ? 0 : volume).catch(() => {});
  });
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

  // Decoded by the window itself (WebCodecs): the sharer's H.264 is constrained baseline.
  const CODEC = "avc1.42E033";

  /** Whether this web view can decode the share itself (WebView2 can; WebKitGTK may not). */
  async function canDecode(): Promise<boolean> {
    if (typeof VideoDecoder === "undefined" || typeof EncodedVideoChunk === "undefined") return false;
    try {
      return !!(await VideoDecoder.isConfigSupported({ codec: CODEC, optimizeForLatency: true })).supported;
    } catch {
      return false;
    }
  }

  type GL = { gl: WebGL2RenderingContext; yuv: WebGLProgram; tex: WebGLTexture[] };

  function setup(gl: WebGL2RenderingContext): GL {
    const sh = (type: number, src: string) => {
      const s = gl.createShader(type)!;
      gl.shaderSource(s, src);
      gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s) ?? "shader");
      return s;
    };
    const program = (fs: string) => {
      const p = gl.createProgram()!;
      gl.attachShader(p, sh(gl.VERTEX_SHADER, VS));
      gl.attachShader(p, sh(gl.FRAGMENT_SHADER, fs));
      gl.bindAttribLocation(p, 0, "pos");
      gl.linkProgram(p);
      return p;
    };
    const yuv = program(FS);
    const buf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buf);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    const texture = (unit: number) => {
      const t = gl.createTexture()!;
      gl.activeTexture(gl.TEXTURE0 + unit);
      gl.bindTexture(gl.TEXTURE_2D, t);
      for (const p of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(gl.TEXTURE_2D, p, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      return t;
    };
    gl.useProgram(yuv);
    const tex = ["ty", "tu", "tv"].map((name, i) => {
      const t = texture(i);
      gl.uniform1i(gl.getUniformLocation(yuv, name), i);
      return t;
    });
    return { gl, yuv, tex };
  }

  function resize(c: HTMLCanvasElement, w: number, h: number) {
    if (c.width !== w || c.height !== h) {
      c.width = w;
      c.height = h;
      size = `${w}×${h}`;
    }
  }

  /** Draw a picture decoded by the window. A 2D canvas takes any pixel format and is the
   * fastest way even without a GPU (4 ms vs 29 ms for a WebGL upload at 1920×1200). */
  function drawVideoFrame(f: VideoFrame) {
    resize(canvas2d!, f.displayWidth, f.displayHeight);
    ctx2d ??= canvas2d!.getContext("2d", { alpha: false });
    ctx2d?.drawImage(f, 0, 0);
  }

  /** Draw a picture decoded by the app (packed I420, see `video::pack`). */
  function draw({ gl, yuv, tex }: GL, buf: ArrayBuffer) {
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
    resize(canvas!, w, h);
    gl.viewport(0, 0, w, h);
    gl.useProgram(yuv);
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
    const g = setup(gl);
    let alive = true;
    let seq = 0;
    let frames = 0;
    let fetchMs = 0;
    let fetches = 0;
    let busy = false;
    const shown = () => {
      frames++;
      if (status !== "live") status = "live";
    };

    // Preferred: the window decodes the H.264 itself, so only small packets cross into
    // the web view. Falls back to decoded pictures from the app (slow on Windows).
    let decoder: VideoDecoder | null = null;
    let waitKey = true;
    /** Frames given to the decoder and not shown yet; reported to the app as the backlog. */
    let inDecoder = 0;
    let windowRestarts = 0;
    let failures = 0;
    let decoded = 0;
    let decodeMs = 0;
    let fed = 0;
    let silentSecs = 0;
    const started = new Map<number, number>();

    const newDecoder = () => {
      try {
        if (decoder && decoder.state !== "closed") decoder.close();
      } catch { /* already closed */ }
      decoder = new VideoDecoder({
        output: (f) => {
          const t0 = started.get(f.timestamp);
          if (t0 !== undefined) {
            decodeMs += performance.now() - t0;
            started.delete(f.timestamp);
          }
          decoded++;
          inDecoder = Math.max(0, inDecoder - 1);
          if (alive) drawVideoFrame(f);
          f.close();
          shown();
        },
        error: (e) => {
          console.warn("screen decoder:", e);
          if (++failures >= 3) useAppDecoding();
          else restart();
        },
      });
      decoder.configure({ codec: CODEC, optimizeForLatency: true });
      waitKey = true;
      started.clear();
      inDecoder = 0; // a new decoder: whatever the old one held is gone
    };
    /** Start over at the next keyframe (also asks the sharer for one). */
    const restart = () => {
      inWindow = true;
      newDecoder();
      setWatchPackets(id, true).catch(() => {});
    };
    const useAppDecoding = () => {
      try {
        if (decoder && decoder.state !== "closed") decoder.close();
      } catch { /* already closed */ }
      decoder = null;
      inWindow = false;
      setWatchPackets(id, false).catch(() => {});
    };

    const feed = (buf: ArrayBuffer) => {
      const view = new DataView(buf);
      for (let at = 0; at + 9 <= buf.byteLength; ) {
        const s = view.getUint32(at, true);
        const key = (view.getUint8(at + 4) & 1) === 1;
        const len = view.getUint32(at + 5, true);
        const data = new Uint8Array(buf, at + 9, len);
        at += 9 + len;
        if (!decoder || decoder.state !== "configured") return;
        if (waitKey && !key) continue;
        if (!key && decoder.decodeQueueSize > 8) {
          // Far behind despite the sharer waiting for us (it stops waiting for a viewer
          // that is slow for long in a group): drop to the next keyframe.
          windowRestarts++;
          waitKey = true;
          setWatchPackets(id, true).catch(() => {});
          return;
        }
        waitKey = false;
        if (started.size > 120) started.clear();
        started.set(s * 1000, performance.now());
        fed++;
        decoder.decode(new EncodedVideoChunk({ type: key ? "key" : "delta", timestamp: s * 1000, data }));
        inDecoder++;
      }
    };

    const tick = async () => {
      if (!alive) return;
      if (!busy) {
        busy = true;
        try {
          const t0 = performance.now();
          if (decoder && decoder.decodeQueueSize > 2) {
            // Still busy: leave new frames with the app for now (it tells the sharer).
          } else if (decoder) {
            const buf = await screenPackets(id, inDecoder);
            if (buf.byteLength > 0) {
              fetchMs += performance.now() - t0;
              fetches++;
              feed(buf);
            }
          } else {
            const buf = await screenFrame(id, seq);
            if (buf.byteLength > 12) {
              fetchMs += performance.now() - t0;
              fetches++;
              seq = new DataView(buf, 0, 4).getUint32(0, true);
              draw(g, buf);
              shown();
            }
          }
        } catch {
          // window closing
        }
        busy = false;
      }
      requestAnimationFrame(tick);
    };
    canDecode().then((ok) => {
      if (!alive) return;
      if (ok) restart();
      requestAnimationFrame(tick);
    });
    let prev: StreamStats | null = null;
    let prevAt = 0;
    const fpsTimer = setInterval(() => {
      const shownNow = frames;
      const fetch = fetches ? fetchMs / fetches : 0;
      const windowDecodes = decoder !== null;
      // Fed but nothing came out for 3 s: this web view can't really decode it.
      silentSecs = windowDecodes && fed > 0 && decoded === 0 ? silentSecs + 1 : 0;
      if (silentSecs >= 3) {
        console.warn("screen decoder produced nothing; using the app's decoder");
        useAppDecoding();
        silentSecs = 0;
      }
      fed = 0;
      const dec = decoded;
      const decMs = dec ? decodeMs / dec : 0;
      fps = shownNow;
      frames = fetches = decoded = 0;
      fetchMs = decodeMs = 0;
      watchStats(id).then((s) => {
        const now = performance.now();
        if (s && prev) {
          const r = statRates(prev, s, (now - prevAt) / 1000);
          mbps = r.mbps;
          hasSound = s.sound;
          const decoding = windowDecodes
            ? `decoded ${dec} fps in this window (${decMs.toFixed(0)} ms)`
            : `decoded ${r.fpsOut} fps by the app (${r.busyMs.toFixed(0)} ms)`;
          const restarts = r.restarts + windowRestarts;
          windowRestarts = 0;
          detail = `received ${r.fpsIn} fps · ${decoding} · shown ${shownNow} fps (fetch ${fetch.toFixed(0)} ms)`
            + ` · ${r.keys} key/s · network: lost ${r.lost}/s, ${r.rttMs.toFixed(1)} ms round trip`
            + (restarts ? ` · ${restarts} restart${restarts > 1 ? "s" : ""} (skipped to a keyframe)` : "")
            + (r.dropped ? ` · ${r.dropped} dropped/s` : "");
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
      try {
        if (decoder && decoder.state !== "closed") decoder.close();
      } catch { /* already closed */ }
      clearInterval(fpsTimer);
      unlisten?.();
      window.removeEventListener("keydown", onKey);
    };
  });
</script>

<div class="stage" role="presentation" onmousemove={poke} ondblclick={toggleFullscreen}>
  <canvas bind:this={canvas} class:hidden={status !== "live" || inWindow}></canvas>
  <canvas bind:this={canvas2d} class:hidden={status !== "live" || !inWindow}></canvas>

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
      {#if hasSound}
        <span class="vol">
          <button onclick={() => (soundMuted = !soundMuted)} aria-pressed={soundMuted} title={soundMuted ? "Unmute the shared sound" : "Mute the shared sound"}>
            {#if soundMuted || volume === 0}
              <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M11 5 6 9H2v6h4l5 4V5zM23 9l-6 6M17 9l6 6" /></svg>
            {:else}
              <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M11 5 6 9H2v6h4l5 4V5zM15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14" /></svg>
            {/if}
            <span class="sr">{soundMuted ? "Unmute" : "Mute"}</span>
          </button>
          <input type="range" min="0" max="1" step="0.05" bind:value={volume} aria-label="Volume of the shared sound"
            oninput={() => (soundMuted = false)} />
        </span>
      {/if}
      <button onclick={toggleFullscreen} title="Full screen (F)">Full screen</button>
    </div>
  {/if}
</div>

<style>
  :global(body) { margin: 0; background: #0d0f12; color: #e7e9ec; font-family: system-ui, -apple-system, "Segoe UI", Ubuntu, sans-serif; font-size: 14px; overflow: hidden; }
  .stage { position: fixed; inset: 0; display: grid; place-items: center; }
  .vol { display: flex; align-items: center; gap: 6px; }
  .vol input { width: 90px; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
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
