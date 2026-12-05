// App sounds, synthesized with Web Audio: no sound files, works offline, nothing to license.
// The page keeps `soundPrefs` in step with the settings; every sound checks them.

import { t } from "$lib/i18n/index.svelte";

export const soundPrefs = {
  on: true,
  /** 0..1 */
  volume: 0.7,
  message: true,
  sent: false,
  ringtone: "chirp" as Ringtone,
  calls: true,
  peep: true,
  /** Busy: nothing plays. */
  busy: false,
};

export type Ringtone = "chirp" | "classic" | "marimba" | "none";
export const RINGTONES: { id: Ringtone; readonly label: string }[] = (["chirp", "classic", "marimba", "none"] as const).map((id) => ({
  id,
  get label() {
    return t(`ring.${id}`);
  },
}));

let ctx: AudioContext | null = null;
function audio(): AudioContext | null {
  try {
    ctx ??= new AudioContext();
    if (ctx.state === "suspended") ctx.resume().catch(() => {});
    return ctx;
  } catch {
    return null;
  }
}

type Wave = OscillatorType;
/** One note: frequency (Hz, or [from, to] for a glide), start and length (s), peak 0..1. */
function note(c: AudioContext, out: AudioNode, f: number | [number, number], at: number, len: number, peak: number, wave: Wave = "sine") {
  const o = c.createOscillator();
  const g = c.createGain();
  o.type = wave;
  const t = c.currentTime + at;
  if (Array.isArray(f)) {
    o.frequency.setValueAtTime(f[0], t);
    o.frequency.exponentialRampToValueAtTime(f[1], t + len);
  } else {
    o.frequency.value = f;
  }
  g.gain.setValueAtTime(0.0001, t);
  g.gain.exponentialRampToValueAtTime(Math.max(peak, 0.0002), t + Math.min(0.015, len / 4));
  g.gain.exponentialRampToValueAtTime(0.0001, t + len);
  o.connect(g).connect(out);
  o.start(t);
  o.stop(t + len + 0.02);
}

function output(c: AudioContext, scale = 1): GainNode {
  const g = c.createGain();
  g.gain.value = soundPrefs.volume * scale;
  g.connect(c.destination);
  return g;
}

const SOUNDS = {
  /** A little bird: two quick rising peeps. */
  message: (c: AudioContext, o: AudioNode) => {
    note(c, o, [1800, 2600], 0, 0.07, 0.25);
    note(c, o, [2000, 3000], 0.1, 0.09, 0.22);
  },
  /** A soft swoosh up. */
  sent: (c: AudioContext, o: AudioNode) => note(c, o, [500, 1100], 0, 0.12, 0.12, "triangle"),
  /** Peep! A bright chirp run. */
  peep: (c: AudioContext, o: AudioNode) => {
    for (let i = 0; i < 3; i++) note(c, o, [1700 + i * 300, 2800 + i * 300], i * 0.09, 0.07, 0.28);
    note(c, o, [3000, 1800], 0.3, 0.18, 0.2);
  },
  join: (c: AudioContext, o: AudioNode) => {
    note(c, o, 660, 0, 0.12, 0.18);
    note(c, o, 990, 0.1, 0.18, 0.18);
  },
  leave: (c: AudioContext, o: AudioNode) => {
    note(c, o, 880, 0, 0.12, 0.16);
    note(c, o, 587, 0.1, 0.2, 0.16);
  },
};
export type SoundKind = keyof typeof SOUNDS;

/** Play a sound if the settings allow it (`force`: a preview from Settings). */
export function playSound(kind: SoundKind, force = false) {
  const p = soundPrefs;
  if (!force) {
    if (!p.on || p.busy) return;
    if (kind === "message" && !p.message) return;
    if (kind === "sent" && !p.sent) return;
    if (kind === "peep" && !p.peep) return;
    if ((kind === "join" || kind === "leave") && !p.calls) return;
  }
  const c = audio();
  if (c) SOUNDS[kind](c, output(c));
}

const RINGS: Record<Exclude<Ringtone, "none">, { every: number; play: (c: AudioContext, o: AudioNode) => void }> = {
  chirp: {
    every: 2000,
    play: (c, o) => {
      for (let i = 0; i < 4; i++) note(c, o, [1500, 2400], i * 0.12, 0.08, 0.25);
      for (let i = 0; i < 4; i++) note(c, o, [1700, 2700], 0.6 + i * 0.12, 0.08, 0.25);
    },
  },
  classic: {
    every: 2000,
    play: (c, o) => {
      note(c, o, 660, 0, 0.22, 0.2);
      note(c, o, 880, 0.25, 0.22, 0.2);
    },
  },
  marimba: {
    every: 2400,
    play: (c, o) => {
      [523, 659, 784, 1047, 784].forEach((f, i) => {
        note(c, o, f, i * 0.16, 0.35, 0.3);
        note(c, o, f * 4, i * 0.16, 0.08, 0.05);
      });
    },
  },
};

/**
 * Ring until the returned function is called. `waiting`: a call is already going on, so just a
 * quiet beep. `tone` overrides the setting (a preview).
 */
export function startRinging(waiting: boolean, tone?: Ringtone): () => void {
  const p = soundPrefs;
  const which = tone ?? p.ringtone;
  if (!tone && (!p.on || p.busy)) return () => {};
  if (which === "none") return () => {};
  const c = audio();
  if (!c) return () => {};
  const ring = waiting
    ? { every: 3000, play: (cx: AudioContext, o: AudioNode) => note(cx, o, 520, 0, 0.25, 0.12) }
    : RINGS[which];
  const out = output(c, waiting ? 0.5 : 1);
  ring.play(c, out);
  const timer = setInterval(() => ring.play(c, out), ring.every);
  let stopped = false;
  return () => {
    if (stopped) return;
    stopped = true;
    clearInterval(timer);
    out.gain.setTargetAtTime(0, c.currentTime, 0.02);
    setTimeout(() => out.disconnect(), 200);
  };
}

/** One round of a ringtone (Settings preview). */
export function previewRingtone(tone: Ringtone) {
  const stop = startRinging(false, tone);
  setTimeout(stop, 1800);
}
