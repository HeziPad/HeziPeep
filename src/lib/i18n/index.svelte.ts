// UI languages. Every text the page shows goes through `t()` (or `tn()` for counts); the
// words live in one dictionary per language (`en.ts` is the source, the others are typed
// `Record<Key, string>`, so `npm run check` fails if one misses a key).
//
// A new language = a dictionary file, an entry in LANGUAGES and DICTS, and the same code in
// Rust `src-tauri/src/i18n.rs` (tray, window titles). Right-to-left languages get
// `<html dir="rtl">`: the CSS uses logical properties (inline-start/end) so the layout mirrors.

import { invoke } from "@tauri-apps/api/core";
import { en, type Key } from "./en";
import { he } from "./he";
import { ERRORS } from "./errors";

export type { Key };
export type LangCode = "en" | "he";

export interface Language {
  code: LangCode;
  /** Its own name for itself (shown in the picker as is). */
  name: string;
  dir: "ltr" | "rtl";
  /** For dates, times and plural rules. */
  locale: string;
}

export const LANGUAGES: Language[] = [
  { code: "en", name: "English", dir: "ltr", locale: "en-US" },
  { code: "he", name: "עברית", dir: "rtl", locale: "he-IL" },
];

const DICTS: Record<LangCode, Record<Key, string>> = { en, he };

const isCode = (c: string | null | undefined): c is LangCode => LANGUAGES.some((l) => l.code === c);

// The last language used, so a Hebrew window doesn't flash English and left-to-right while
// the settings load.
const CACHE = "peeps.lang";
const cached = localStorage.getItem(CACHE);

export const i18n = $state<{ lang: LangCode }>({ lang: isCode(cached) ? cached : "en" });

export const language = (): Language => LANGUAGES.find((l) => l.code === i18n.lang) ?? LANGUAGES[0];

function applyToDocument() {
  const l = language();
  document.documentElement.lang = l.code;
  document.documentElement.dir = l.dir;
}
applyToDocument();

let systemLang: Promise<LangCode> | null = null;
/** The PC's language (Rust decides, the same way the tray does). */
export function systemLanguage(): Promise<LangCode> {
  systemLang ??= invoke<string>("system_language")
    .then((c) => (isCode(c) ? c : "en"))
    .catch(() => "en" as LangCode);
  return systemLang;
}

/** Switch to the `language` setting ("system" = the PC's language). */
export async function setLanguage(setting: string | undefined) {
  const code = isCode(setting) ? setting : await systemLanguage();
  i18n.lang = code;
  localStorage.setItem(CACHE, code);
  applyToDocument();
}

type Params = Record<string, string | number>;

function fill(s: string, params?: Params) {
  if (!params) return s;
  return s.replace(/\{(\w+)\}/g, (m, k) => (k in params ? String(params[k]) : m));
}

/** The text for `key` in the current language, with `{name}`s filled in. */
export function t(key: Key, params?: Params): string {
  return fill(DICTS[i18n.lang][key] ?? en[key] ?? key, params);
}

/** Keys that have plural forms: `<base>_one`, `<base>_two` (Hebrew), `<base>_other`. */
type PluralBase = Key extends infer K ? (K extends `${infer B}_other` ? B : never) : never;

const pluralRules = new Map<string, Intl.PluralRules>();
/** A text with a count, in the right plural form; `{n}` is the count. */
export function tn(base: PluralBase, n: number, params?: Params): string {
  const locale = language().locale;
  let rules = pluralRules.get(locale);
  if (!rules) pluralRules.set(locale, (rules = new Intl.PluralRules(locale)));
  const dict = DICTS[i18n.lang] as Record<string, string>;
  const form = rules.select(n);
  const s = dict[`${base}_${form}`] ?? dict[`${base}_other`] ?? (en as Record<string, string>)[`${base}_other`];
  return fill(s, { n, ...params });
}

/** Time of day, like 14:05 or 2:05 PM. */
export const fmtTime = (ts: number) => new Date(ts).toLocaleTimeString(language().locale, { hour: "2-digit", minute: "2-digit" });

/** A long date: Thursday, 5 December 2026. */
export const fmtDate = (ts: number) =>
  new Date(ts).toLocaleDateString(language().locale, { weekday: "long", day: "numeric", month: "long", year: "numeric" });

/** "5 minutes ago" and the like. */
export function fmtAgo(secs: number): string {
  if (secs < 10) return t("time.justNow");
  const rtf = new Intl.RelativeTimeFormat(language().locale, { numeric: "auto", style: "short" });
  if (secs < 60) return rtf.format(-secs, "second");
  if (secs < 3600) return rtf.format(-Math.floor(secs / 60), "minute");
  if (secs < 86400) return rtf.format(-Math.floor(secs / 3600), "hour");
  return rtf.format(-Math.floor(secs / 86400), "day");
}

// ---- Errors and reasons from Rust ----
// Rust keeps English texts: they are logged, compared in code, stored and sent between peers
// (a transfer's error can come from the other computer). Known ones are translated here.
// A row is [English text, key]; a text ending in ":" matches "<text> <detail>" and keeps the
// detail; `{x}` in the English matches any value, which the key gets as `{x}`.

const exact = new Map<string, Key>();
const patterns: { re: RegExp; names: string[]; key: Key; fixed: number }[] = [];
for (const [text, key] of ERRORS) {
  if (!text.includes("{") && !text.endsWith(":")) {
    exact.set(text, key);
    continue;
  }
  const names: string[] = [];
  let src = text.replace(/[.*+?^$()|[\]\\]/g, "\\$&").replace(/\{(\w+)\}/g, (_m, name) => {
    names.push(name);
    return "(.+?)";
  });
  if (text.endsWith(":")) {
    names.push("detail");
    src += " ([\\s\\S]+)";
  }
  patterns.push({ re: new RegExp(`^${src}$`), names, key, fixed: text.replace(/\{\w+\}/g, "").length });
}
// The most specific first: "Can't create the folder {path}" before "Can't create {path}".
patterns.sort((a, b) => b.fixed - a.fixed);

/** An error or reason from Rust in the current language (unknown ones as they came). */
export function errorText(e: unknown): string {
  const msg = String(e ?? "").replace(/^Error: /, "").trim();
  const k = exact.get(msg);
  if (k) return t(k);
  for (const p of patterns) {
    const m = p.re.exec(msg);
    if (m) {
      const params: Params = {};
      p.names.forEach((n, i) => (params[n] = n === "detail" ? errorText(m[i + 1]) : m[i + 1]));
      return t(p.key, params);
    }
  }
  return msg;
}
