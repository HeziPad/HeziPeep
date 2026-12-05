<script lang="ts">
  import { onMount } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import {
    answerControlOffer, controlInput, fmtMbps, getShares, onShare, requestControl, screenFrame, screenPackets, setWatchPackets, setWatchVolume,
    statRates, stopControl, watchShare, watchStats, type ControlStatus, type InputEvent, type StreamStats,
    getSettings, onSettingsChanged,
  } from "$lib/api";
  import { errorText, setLanguage, t } from "$lib/i18n/index.svelte";

  // The UI language follows the settings, like the main window.
  getSettings().then((s) => setLanguage(s.language)).catch(() => {});
  onSettingsChanged((s) => setLanguage(s.language));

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
  // Remote control: the sharer lets us ask (Windows sharers); `ctl` is where we are.
  let canControl = $state(false);
  /** The sharer is recording this share. */
  let recording = $state(false);
  let ctl = $state<ControlStatus>("none");
  let ctlNote = $state("");
  let noteTimer: ReturnType<typeof setTimeout> | undefined;
  const controlling = $derived(ctl === "active" || ctl === "paused");
  function note(text: string) {
    ctlNote = text;
    clearTimeout(noteTimer);
    noteTimer = setTimeout(() => (ctlNote = ""), 5000);
  }
  async function ctlRun(f: () => Promise<void>) {
    try {
      await f();
    } catch (e) {
      note(errorText(e));
    }
  }

  // Input for the sharer, sent once per animation frame. Moves are merged (only the newest
  // counts) but stay in order with presses and releases.
  let queue: InputEvent[] = [];
  let pendingMove: InputEvent | null = null;
  let wheelX = 0;
  let wheelY = 0;
  const heldKeys = new Set<string>();
  const heldButtons = new Set<number>();
  let flushing = false;
  function push(e: InputEvent) {
    if (pendingMove) {
      queue.push(pendingMove);
      pendingMove = null;
    }
    queue.push(e);
  }
  function flush() {
    if (pendingMove) {
      queue.push(pendingMove);
      pendingMove = null;
    }
    const dx = Math.trunc(wheelX);
    const dy = Math.trunc(wheelY);
    if (dx || dy) {
      queue.push({ t: "wheel", dx, dy });
      wheelX -= dx;
      wheelY -= dy;
    }
    if (!queue.length || flushing) return;
    const events = queue;
    queue = [];
    flushing = true;
    controlInput(id, events).catch(() => {}).finally(() => (flushing = false));
  }
  /** Let go of everything we hold (window lost focus, or control ended). */
  function releaseAll() {
    for (const code of heldKeys) push({ t: "key", code, down: false });
    for (const b of heldButtons) push({ t: "button", b, down: false });
    heldKeys.clear();
    heldButtons.clear();
    flush();
  }

  /** Where on the shared picture a pointer is (0..1 each way), or null if beside it. */
  function spot(e: MouseEvent): { x: number; y: number } | null {
    const c = inWindow ? canvas2d : canvas;
    if (!c || !c.width || !c.height) return null;
    const r = c.getBoundingClientRect();
    // The canvas is letterboxed (object-fit: contain).
    const scale = Math.min(r.width / c.width, r.height / c.height);
    const w = c.width * scale;
    const h = c.height * scale;
    const x = (e.clientX - r.left - (r.width - w) / 2) / w;
    const y = (e.clientY - r.top - (r.height - h) / 2) / h;
    return x >= 0 && x <= 1 && y >= 0 && y <= 1 ? { x, y } : null;
  }
  const onPicture = (e: Event) => e.target instanceof HTMLCanvasElement;

  function pointerMove(e: PointerEvent) {
    if (!controlling || !onPicture(e)) return;
    const p = spot(e);
    if (p) pendingMove = { t: "move", ...p };
  }
  function pointerDown(e: PointerEvent) {
    if (!controlling || !onPicture(e) || e.button < 0 || e.button > 4) return;
    const p = spot(e);
    if (!p) return;
    e.preventDefault();
    (e.target as Element).setPointerCapture?.(e.pointerId);
    pendingMove = { t: "move", ...p };
    push({ t: "button", b: e.button, down: true });
    heldButtons.add(e.button);
  }
  function pointerUp(e: PointerEvent) {
    if (!controlling || !heldButtons.has(e.button)) return;
    e.preventDefault();
    const p = spot(e);
    if (p) pendingMove = { t: "move", ...p };
    push({ t: "button", b: e.button, down: false });
    heldButtons.delete(e.button);
  }
  function wheel(e: WheelEvent) {
    if (!controlling || !onPicture(e)) return;
    e.preventDefault();
    // To wheel units (120 a notch): pixels ~100 a notch, lines 3 a notch, pages ~3 notches.
    const k = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 360 : 1.2;
    wheelX += e.deltaX * k;
    wheelY += e.deltaY * k;
  }
  function key(e: KeyboardEvent, down: boolean) {
    if (!controlling || !e.code || e.code === "Unidentified") return false;
    e.preventDefault();
    e.stopPropagation();
    if (down) heldKeys.add(e.code);
    else if (!heldKeys.delete(e.code)) return true;
    push({ t: "key", code: e.code, down });
    return true;
  }
  $effect(() => {
    if (!controlling) {
      // Ended (by either side): nothing stays pressed on our side either.
      heldKeys.clear();
      heldButtons.clear();
      queue = [];
      pendingMove = null;
      return;
    }
    let raf = 0;
    const loop = () => {
      flush();
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    // A hidden window gets no animation frames: still send releases.
    const timer = setInterval(flush, 100);
    const down = (e: KeyboardEvent) => key(e, true);
    const up = (e: KeyboardEvent) => key(e, false);
    const blur = () => releaseAll();
    const menu = (e: Event) => e.preventDefault();
    window.addEventListener("keydown", down, true);
    window.addEventListener("keyup", up, true);
    window.addEventListener("blur", blur);
    window.addEventListener("contextmenu", menu);
    return () => {
      cancelAnimationFrame(raf);
      clearInterval(timer);
      window.removeEventListener("keydown", down, true);
      window.removeEventListener("keyup", up, true);
      window.removeEventListener("blur", blur);
      window.removeEventListener("contextmenu", menu);
    };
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
      message = errorText(e);
    }
  }

  onMount(() => {
    const gl = canvas!.getContext("webgl2", { antialias: false, alpha: false });
    if (!gl) {
      status = "ended";
      message = t("view.noWebgl");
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
    /** Decoded pictures waiting for a screen refresh, oldest first. */
    const ready: VideoFrame[] = [];
    let unseen = 0;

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
          if (!alive) return f.close();
          ready.push(f);
          // The window isn't refreshing (hidden): keep only the newest few.
          while (ready.length > 3) {
            ready.shift()!.close();
            unseen++;
          }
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
      for (const f of ready.splice(0)) f.close();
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
    // One picture per screen refresh. Drawn as soon as decoded, two frames that arrived
    // close together (network or encoding jitter) landed in the same refresh and the first
    // was never seen, then the next refresh had nothing new: a stutter. Waiting here, the
    // second one fills that gap instead. More than two waiting means the sharer runs
    // faster than this screen: drop the oldest so the delay stays short.
    const present = () => {
      if (!alive) return;
      while (ready.length > 2) {
        ready.shift()!.close();
        unseen++;
      }
      const f = ready.shift();
      if (f) {
        drawVideoFrame(f);
        f.close();
        shown();
      }
      requestAnimationFrame(present);
    };
    requestAnimationFrame(present);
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
            ? t("view.decWindow", { n: dec, ms: decMs.toFixed(0) })
            : t("view.decApp", { n: r.fpsOut, ms: r.busyMs.toFixed(0) });
          const restarts = r.restarts + windowRestarts;
          const late = unseen;
          windowRestarts = unseen = 0;
          detail = t("view.detail", { in: r.fpsIn, decoding, shown: shownNow, fetch: fetch.toFixed(0), keys: r.keys, lost: r.lost, rtt: r.rttMs.toFixed(1) })
            + (restarts ? ` · ${t("view.restarts", { n: restarts })}` : "")
            + (r.dropped ? ` · ${t("view.dropped", { n: r.dropped })}` : "")
            + (late ? ` · ${t("view.late", { n: late })}` : "");
        }
        prev = s;
        prevAt = now;
      }).catch(() => {});
    }, 1000);

    let unlisten: (() => void) | undefined;
    getShares().then((all) => {
      const s = all.find((x) => x.id === id);
      if (s) {
        canControl = s.can_control;
        ctl = s.control;
        recording = s.recording;
      }
    }).catch(() => {});
    onShare((s) => {
      if (s.id !== id) return;
      recording = s.status !== "ended" && s.recording;
      if (s.status !== "ended") {
        canControl = s.can_control;
        ctl = s.control;
        if (s.status === "watching" && s.reason) note(errorText(s.reason));
      } else {
        ctl = "none";
      }
      if (s.status === "ended") {
        status = "ended";
        message = s.reason ? errorText(s.reason) : t("view.ended");
      } else if (s.status === "offered" && s.reason) {
        status = "interrupted";
        message = errorText(s.reason);
      }
    }).then((u) => (unlisten = u));

    const onKey = (e: KeyboardEvent) => {
      if (controlling) return; // keys go to the shared screen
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
      for (const f of ready.splice(0)) f.close();
      clearInterval(fpsTimer);
      unlisten?.();
      window.removeEventListener("keydown", onKey);
    };
  });
</script>

<div class="stage" class:controlling role="presentation" onmousemove={poke} ondblclick={() => controlling || toggleFullscreen()}
  onpointermove={pointerMove} onpointerdown={pointerDown} onpointerup={pointerUp} onpointercancel={pointerUp} onwheel={wheel}>
  <canvas bind:this={canvas} class:hidden={status !== "live" || inWindow}></canvas>
  <canvas bind:this={canvas2d} class:hidden={status !== "live" || !inWindow}></canvas>

  {#if status !== "live"}
    <div class="overlay">
      {#if status === "connecting"}
        <div class="spinner" aria-hidden="true"></div>
        <p>{t("view.connecting")}</p>
      {:else if status === "interrupted"}
        <p>{message}</p>
        <button onclick={reconnect}>{t("view.reconnect")}</button>
      {:else}
        <p>{message}</p>
        <button onclick={() => getCurrentWindow().close()}>{t("common.close")}</button>
      {/if}
    </div>
  {/if}

  {#if status === "live"}
    <div class="bar" class:show={showInfo}>
      <span>{size} · {fps} fps · {fmtMbps(mbps)} Mbit/s{#if detail}<small class="detail">{detail}</small>{/if}</span>
      {#if hasSound}
        <span class="vol">
          <button onclick={() => (soundMuted = !soundMuted)} aria-pressed={soundMuted} title={soundMuted ? t("view.unmuteSound") : t("view.muteSound")}>
            {#if soundMuted || volume === 0}
              <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M11 5 6 9H2v6h4l5 4V5zM23 9l-6 6M17 9l6 6" /></svg>
            {:else}
              <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M11 5 6 9H2v6h4l5 4V5zM15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14" /></svg>
            {/if}
            <span class="sr">{soundMuted ? t("cb.unmute") : t("cb.mute")}</span>
          </button>
          <input type="range" min="0" max="1" step="0.05" bind:value={volume} aria-label={t("view.volume")}
            oninput={() => (soundMuted = false)} />
        </span>
      {/if}
      {#if canControl && ctl === "none"}
        <button onclick={() => ctlRun(() => requestControl(id))} title={t("view.requestTitle")}>{t("view.request")}</button>
      {:else if ctl === "requested"}
        <button onclick={() => ctlRun(() => stopControl(id))} title={t("view.withdraw")}>{t("view.askingCancel")}</button>
      {/if}
      <button onclick={toggleFullscreen} title={controlling ? t("view.fullscreen") : t("view.fullscreenF")}>{t("view.fullscreen")}</button>
    </div>
  {/if}

  {#if status === "live" && recording}
    <div class="recbadge" role="status" title={t("view.recTitle")}>{t("sb.recBadge")}</div>
  {/if}

  {#if status === "live" && (ctl === "offered" || controlling || ctlNote)}
    <div class="ctlbar" class:on={controlling} role="status">
      {#if ctl === "offered"}
        <span>{t("view.offer")}</span>
        <button class="accept" onclick={() => ctlRun(() => answerControlOffer(id, true))}>{t("file.accept")}</button>
        <button onclick={() => ctlRun(() => answerControlOffer(id, false))}>{t("file.decline")}</button>
      {:else if controlling}
        <span>{ctl === "paused" ? t("view.pausedCtl") : t("view.controlling")}</span>
        <button onclick={() => { releaseAll(); ctlRun(() => stopControl(id)); }}>{t("view.stopControl")}</button>
      {:else}
        <span>{ctlNote}</span>
      {/if}
    </div>
  {/if}
</div>

<style>
  :global(body) { margin: 0; background: #0d0f12; color: #e7e9ec; font-family: "Nunito Variable", "Varela Round", system-ui, -apple-system, "Segoe UI", Ubuntu, sans-serif; font-size: 14px; overflow: hidden; }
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
    position: absolute; top: 12px; inset-inline-end: 12px; display: flex; gap: 10px; align-items: center;
    background: rgba(0, 0, 0, 0.55); padding-block: 6px; padding-inline: 12px 8px; border-radius: 10px; font-size: 12px;
    opacity: 0; transition: opacity 0.2s;
  }
  .bar.show { opacity: 1; }
  .stage.controlling { cursor: crosshair; box-shadow: inset 0 0 0 2px #e0a020; }
  .ctlbar {
    position: absolute; top: 12px; left: 50%; transform: translateX(-50%); display: flex; gap: 10px; align-items: center;
    background: rgba(0, 0, 0, 0.7); padding-block: 6px; padding-inline: 14px 8px; border-radius: 10px; font-size: 13px; cursor: default;
  }
  .recbadge {
    position: absolute; top: 12px; inset-inline-start: 12px; padding: 3px 10px; border-radius: 999px; background: rgba(214, 69, 69, 0.9);
    color: #fff; font-size: 12px; font-weight: 600; pointer-events: none;
  }
  .ctlbar.on { background: rgba(150, 100, 10, 0.85); }
  .ctlbar .accept { background: #2f7de1; border-color: #2f7de1; font-weight: 600; }
  .spinner { width: 26px; height: 26px; border: 3px solid rgba(255, 255, 255, 0.2); border-top-color: #fff; border-radius: 50%; animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (prefers-reduced-motion: reduce) { .spinner { animation: none; } }
</style>
