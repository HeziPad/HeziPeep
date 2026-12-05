<script lang="ts">
  import { t } from "$lib/i18n/index.svelte";
  import type { Snippet } from "svelte";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import EmojiPicker from "$lib/EmojiPicker.svelte";
  import { QUICK_REACTIONS } from "$lib/emoji";
  import { looks } from "$lib/looks.svelte";
  import type { Reaction } from "$lib/api";

  let {
    id, outgoing, text, deleted, edited, reactions, reply = null, sender = null, mentionNames = [], mentionsMe = false,
    pending = false, flash = false, nameOf, onReply, onReact, onEdit, onDelete, onJump, meta,
  }: {
    id: string;
    outgoing: boolean;
    /** What it says now (after edits). */
    text: string;
    deleted: boolean;
    edited: boolean;
    reactions: Reaction[];
    /** The message this answers, if any. */
    reply?: { id: string; name: string; text: string } | null;
    /** Group: the author's name above the text. */
    sender?: string | null;
    /** Group: names highlighted after an @. */
    mentionNames?: string[];
    mentionsMe?: boolean;
    pending?: boolean;
    /** Briefly highlighted (search result, jumped to). */
    flash?: boolean;
    nameOf: (id: string) => string;
    onReply: () => void;
    onReact: (emoji: string, on: boolean) => void;
    onEdit?: () => void;
    onDelete?: () => void;
    onJump: (id: string) => void;
    /** Time and delivery marks. */
    meta: Snippet;
  } = $props();

  let picking = $state(false);
  let copied = $state(false);

  type Seg = { t: "text" | "link" | "mention"; s: string };
  const URL_RE = String.raw`(?:https?:\/\/|mailto:)[^\s<>"]+[^\s<>".,;:!?)\]']`;
  const escapeRe = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

  /** Text split into plain text, links and @mentions. */
  const segments = $derived.by((): Seg[] => {
    const names = mentionNames.filter(Boolean).sort((a, b) => b.length - a.length).map((n) => "@" + escapeRe(n));
    const re = new RegExp(`(${URL_RE})${names.length ? `|(${names.join("|")})` : ""}`, "gi");
    const out: Seg[] = [];
    let last = 0;
    for (const m of text.matchAll(re)) {
      if (m.index > last) out.push({ t: "text", s: text.slice(last, m.index) });
      out.push({ t: m[1] ? "link" : "mention", s: m[0] });
      last = m.index + m[0].length;
    }
    if (last < text.length) out.push({ t: "text", s: text.slice(last) });
    return out;
  });

  /** Only one to three emoji: show them big. */
  const bigEmoji = $derived(!deleted && /^(\p{Extended_Pictographic}(️|‍\p{Extended_Pictographic}|\p{Emoji_Modifier})*\s*){1,3}$/u.test(text.trim()));

  const mine = (r: Reaction) => r.by.includes(looks.me);

  function quickReact(e: string) {
    const r = reactions.find((x) => x.emoji === e);
    onReact(e, !(r && mine(r)));
  }

  async function copy() {
    await navigator.clipboard.writeText(text).catch(() => {});
    copied = true;
    setTimeout(() => (copied = false), 1200);
  }
</script>

<div class="row" class:out={outgoing} class:flash id={`msg-${id}`}>
  <div class="wrap">
    {#if !deleted}
      <div class="tools" class:open={picking} role="toolbar" aria-label={t("msg.actions")}>
        {#each QUICK_REACTIONS as e (e)}
          <button type="button" class="emo" title={t("msg.react", { e })} onclick={() => quickReact(e)}>{e}</button>
        {/each}
        <span class="picker-at">
          <button type="button" title={t("msg.moreReactions")} aria-label={t("msg.moreReactions")} onclick={() => (picking = !picking)}>
            <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="9" /><path d="M8.5 14.5s1.3 2 3.5 2 3.5-2 3.5-2M9 9.5h.01M15 9.5h.01" /></svg>
          </button>
          {#if picking}
            <EmojiPicker align={outgoing ? "end" : "start"} onClose={() => (picking = false)}
              onPick={(e) => { picking = false; const r = reactions.find((x) => x.emoji === e); onReact(e, !(r && mine(r))); }} />
          {/if}
        </span>
        <span class="sep"></span>
        <button type="button" title={t("msg.reply")} aria-label={t("msg.reply")} onclick={onReply}>
          <svg class="flip-rtl" viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 14L4 9l5-5" /><path d="M4 9h10a6 6 0 0 1 6 6v5" /></svg>
        </button>
        <button type="button" title={copied ? t("msg.copied") : t("msg.copy")} aria-label={t("msg.copy")} onclick={copy}>
          {#if copied}✓{:else}<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2"><rect x="9" y="9" width="12" height="12" rx="2" /><path d="M5 15H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v1" /></svg>{/if}
        </button>
        {#if onEdit}
          <button type="button" title={t("msg.edit")} aria-label={t("msg.edit")} onclick={onEdit}>
            <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z" /></svg>
          </button>
        {/if}
        {#if onDelete}
          <button type="button" class="danger" title={t("msg.delete")} aria-label={t("msg.delete")} onclick={onDelete}>
            <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6" /></svg>
          </button>
        {/if}
      </div>
    {/if}
    <div class="bubble" class:pending class:deleted class:mention={mentionsMe && !outgoing} class:big={bigEmoji}>
      {#if sender}<div class="sender" dir="auto">{sender}</div>{/if}
      {#if reply && !deleted}
        <button type="button" class="quote" onclick={() => onJump(reply.id)} title={t("msg.showReplied")}>
          <span class="qname" dir="auto">{reply.name}</span>
          <span class="qtext" dir="auto">{reply.text || t("msg.notLoaded")}</span>
        </button>
      {/if}
      {#if deleted}
        <div class="text gone">{t("msg.deleted")}</div>
      {:else}
        <div class="text" dir="auto">{#each segments as seg, i (i)}{#if seg.t === "link"}<a href={seg.s} onclick={(e) => { e.preventDefault(); openUrl(seg.s).catch(() => {}); }}>{seg.s}</a>{:else if seg.t === "mention"}<span class="at">{seg.s}</span>{:else}{seg.s}{/if}{/each}</div>
      {/if}
      <div class="meta">{#if edited && !deleted}<span class="edited" title={t("msg.editedTitle")}>{t("msg.edited")}</span>{/if}{@render meta()}</div>
    </div>
    {#if reactions.length && looks.showReactions && !deleted}
      <div class="reactions">
        {#each reactions as r (r.emoji)}
          <button type="button" class="chip" class:me={mine(r)} onclick={() => onReact(r.emoji, !mine(r))}
            title={r.by.map((b) => (b === looks.me ? t("msg.you") : nameOf(b))).join(", ")}>
            <span class="e">{r.emoji}</span>{#if r.by.length > 1}<span class="n">{r.by.length}</span>{/if}
          </button>
        {/each}
      </div>
    {/if}
  </div>
</div>

<style>
  .row { display: flex; }
  .row.out { justify-content: flex-end; }
  .wrap { position: relative; max-width: min(70%, 560px); display: flex; flex-direction: column; }
  .row.out .wrap { align-items: flex-end; }
  /* Bubbly: round, with the corner nearest the speaker tucked in. */
  .row { animation: pop 0.14s ease-out; }
  @keyframes pop { from { transform: scale(0.96) translateY(4px); opacity: 0; } }
  @media (prefers-reduced-motion: reduce) { .row { animation: none; } }
  .bubble {
    padding: 8px 13px 5px; border-radius: 18px; border-end-start-radius: 6px; background: var(--panel); border: 1px solid transparent; max-width: 100%;
    box-shadow: var(--shadow-1); transition: box-shadow 0.3s;
  }
  .row.out .bubble { background: var(--accent); color: var(--on-accent); border-color: var(--accent); border-radius: 18px; border-end-end-radius: 6px; }
  .bubble.pending { opacity: 0.7; }
  .bubble.mention { border-color: #e5a50a; box-shadow: inset 3px 0 0 #e5a50a, var(--shadow-1); }
  :global([dir="rtl"]) .bubble.mention { box-shadow: inset -3px 0 0 #e5a50a, var(--shadow-1); }
  .bubble.deleted { background: none; border-color: var(--line); border-style: dashed; color: var(--muted); box-shadow: none; }
  .row.out .bubble.deleted { background: none; color: var(--muted); border-color: var(--line); }
  .bubble.big { background: none; border-color: transparent; padding: 0 2px; box-shadow: none; }
  .row.out .bubble.big { background: none; border-color: transparent; color: var(--text); }
  .bubble.big .text { font-size: 38px; line-height: 1.15; }
  .row.flash .bubble { box-shadow: 0 0 0 3px color-mix(in srgb, #e5a50a 70%, transparent); }
  .sender { font-size: 12px; font-weight: 800; color: var(--accent-strong); margin-bottom: 2px; }
  .text { white-space: pre-wrap; overflow-wrap: anywhere; line-height: 1.4; }
  .text.gone { font-style: italic; }
  .text a { color: inherit; text-decoration: underline; }
  .at { font-weight: 650; background: color-mix(in srgb, #e5a50a 25%, transparent); border-radius: 4px; padding: 0 2px; }
  .meta { font-size: 11px; opacity: 0.7; text-align: end; margin-top: 2px; display: flex; gap: 4px; justify-content: flex-end; align-items: center; }
  .bubble.big .meta { color: var(--muted); opacity: 1; }
  .edited { font-style: italic; }
  .quote {
    display: flex; flex-direction: column; text-align: start; width: 100%; border: 0; margin: 2px 0 5px; padding: 4px 8px;
    border-inline-start: 3px solid currentColor; border-radius: 6px; background: color-mix(in srgb, currentColor 10%, transparent); font-size: 12.5px;
  }
  .qname { font-weight: 650; }
  .qtext { opacity: 0.85; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 420px; }

  /* Easy to reach: shown while the pointer is anywhere on the message's line, kept for a
     moment after it leaves (crossing a gap or a corner doesn't close it), and an invisible
     strip bridges the space down to the bubble. */
  .tools {
    position: absolute; top: -30px; z-index: 5; display: flex; align-items: center; gap: 1px; padding: 2px 4px;
    background: var(--panel); border: 1px solid var(--line); border-radius: 10px; box-shadow: 0 4px 16px rgba(0, 0, 0, 0.12);
    visibility: hidden; opacity: 0; transition: opacity 0.12s 0.3s, visibility 0s 0.42s;
  }
  .tools::after { content: ""; position: absolute; inset-inline: -10px; top: 100%; height: 12px; }
  .row:not(.out) .tools { inset-inline-start: 0; }
  .row.out .tools { inset-inline-end: 0; }
  .row:hover .tools, .tools:focus-within, .tools.open { visibility: visible; opacity: 1; transition: opacity 0.08s, visibility 0s; }
  /* Only one at a time: once another message is hovered, every other bar goes at once (no
     lingering, and a bar kept by focus after a click goes too). An open emoji picker stays. */
  :global(.messages:has(.row:hover)) .row:not(:hover) .tools:not(.open) { visibility: hidden; opacity: 0; transition: none; }
  .tools button { border: 0; background: none; padding: 3px 5px; border-radius: 6px; color: var(--muted); display: grid; place-items: center; line-height: 1; }
  .tools button:hover { background: var(--bg); color: var(--text); }
  .tools .emo { font-size: 16px; transition: transform 0.1s; }
  .tools .emo:hover { transform: scale(1.25); background: none; }
  .tools .danger:hover { color: var(--err); }
  .sep { width: 1px; height: 16px; background: var(--line); margin: 0 3px; }
  .picker-at { position: relative; display: grid; }
  .picker-at :global(.picker) { bottom: calc(100% + 8px); }

  .reactions { display: flex; flex-wrap: wrap; gap: 4px; margin-top: -4px; padding: 0 6px; position: relative; z-index: 1; }
  .chip {
    display: inline-flex; align-items: center; gap: 3px; padding: 1px 7px; border-radius: 999px; font-size: 13px;
    background: var(--panel); border: 1px solid var(--line); box-shadow: 0 1px 3px rgba(0, 0, 0, 0.08);
  }
  .chip.me { border-color: var(--accent); background: var(--accent-soft); }
  .chip .n { font-size: 11.5px; font-weight: 600; color: var(--muted); }
  .chip.me .n { color: var(--accent-strong); }
  @media (prefers-reduced-motion: reduce) { .tools .emo { transition: none; } }
</style>
