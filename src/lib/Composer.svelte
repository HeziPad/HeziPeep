<script lang="ts">
  import { errorText, t } from "$lib/i18n/index.svelte";
  import EmojiPicker from "$lib/EmojiPicker.svelte";
  import Avatar from "$lib/Avatar.svelte";
  import { savePasted, sendTyping, type ChatScope } from "$lib/api";

  let {
    scope, placeholder, members = [], reply = $bindable(null), editing = $bindable(null),
    onSend, onSaveEdit, onFiles, onPickFiles, onEditLast, onError,
  }: {
    scope: ChatScope;
    placeholder: string;
    /** Group members others can be @mentioned from (not me). */
    members?: { id: string; name: string }[];
    /** Answering this message. */
    reply?: { id: string; name: string; text: string } | null;
    /** Changing this message of mine. */
    editing?: { id: string; text: string } | null;
    onSend: (text: string, mentions: string[]) => Promise<void>;
    onSaveEdit: (id: string, text: string) => Promise<void>;
    onFiles: (paths: string[]) => void;
    onPickFiles: () => void;
    /** Up arrow in an empty box: edit my last message. */
    onEditLast?: () => void;
    onError: (e: string) => void;
  } = $props();

  let text = $state("");
  let input: HTMLTextAreaElement | undefined = $state();
  let emoji = $state(false);
  let lastTyping = 0;
  /** @mention suggestions: the query after "@" and the highlighted one. */
  let mention = $state<{ q: string; at: number; sel: number } | null>(null);

  const suggestions = $derived(
    mention ? members.filter((m) => m.name.toLowerCase().includes(mention!.q.toLowerCase())).slice(0, 6) : [],
  );

  export function focus() {
    input?.focus();
  }

  // Start editing: put the text in the box.
  let editingId = "";
  $effect(() => {
    const e = editing;
    if (e && e.id !== editingId) {
      editingId = e.id;
      text = e.text;
      queueMicrotask(() => {
        autosize();
        input?.focus();
        input?.setSelectionRange(text.length, text.length);
      });
    } else if (!e && editingId) {
      editingId = "";
      text = "";
      queueMicrotask(autosize);
    }
  });
  $effect(() => {
    if (reply) queueMicrotask(() => input?.focus());
  });

  function autosize() {
    if (!input) return;
    input.style.height = "auto";
    input.style.height = Math.min(input.scrollHeight, 160) + "px";
  }

  async function submit() {
    const msg = text.trim();
    if (!msg) return;
    try {
      if (editing) {
        await onSaveEdit(editing.id, msg);
        editing = null;
      } else {
        const ids = members.filter((m) => msg.includes("@" + m.name)).map((m) => m.id);
        await onSend(msg, ids);
        reply = null;
      }
      text = "";
      mention = null;
      autosize();
    } catch (e) {
      onError(errorText(e));
    }
  }

  function pickMention(m: { id: string; name: string }) {
    if (!mention || !input) return;
    const caret = input.selectionStart;
    text = text.slice(0, mention.at) + "@" + m.name + " " + text.slice(caret);
    const pos = mention.at + m.name.length + 2;
    mention = null;
    queueMicrotask(() => {
      input?.focus();
      input?.setSelectionRange(pos, pos);
    });
  }

  function onKey(e: KeyboardEvent) {
    if (mention && suggestions.length) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const n = suggestions.length;
        mention.sel = (mention.sel + (e.key === "ArrowDown" ? 1 : n - 1)) % n;
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        pickMention(suggestions[mention.sel]);
        return;
      }
      if (e.key === "Escape") {
        mention = null;
        return;
      }
    }
    if (e.key === "Escape" && (editing || reply)) {
      e.preventDefault();
      editing = null;
      reply = null;
      return;
    }
    if (e.key === "ArrowUp" && !text && !editing && onEditLast) {
      e.preventDefault();
      onEditLast();
      return;
    }
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      submit();
    }
  }

  function onInput() {
    autosize();
    if (input && members.length) {
      const before = text.slice(0, input.selectionStart);
      const m = /(^|\s)@([^\s@]{0,30})$/.exec(before);
      mention = m ? { q: m[2], at: before.length - m[2].length - 1, sel: 0 } : null;
    }
    if (text.trim() && !editing && Date.now() - lastTyping > 3000) {
      lastTyping = Date.now();
      sendTyping(scope).catch(() => {});
    }
  }

  function insert(s: string) {
    const at = input?.selectionStart ?? text.length;
    const end = input?.selectionEnd ?? text.length;
    text = text.slice(0, at) + s + text.slice(end);
    queueMicrotask(() => {
      input?.focus();
      input?.setSelectionRange(at + s.length, at + s.length);
      autosize();
    });
  }

  async function onPaste(e: ClipboardEvent) {
    const files = [...(e.clipboardData?.files ?? [])].filter((f) => f.type.startsWith("image/"));
    if (!files.length) return;
    e.preventDefault();
    try {
      const paths: string[] = [];
      for (const f of files) {
        const ext = f.type.split("/")[1]?.replace("jpeg", "jpg") || "png";
        const stamp = new Date().toLocaleString("sv").replace(/[: ]/g, (c) => (c === ":" ? "." : " "));
        paths.push(await savePasted(`${t("comp.pasted", { stamp })}.${ext}`, new Uint8Array(await f.arrayBuffer())));
      }
      onFiles(paths);
    } catch (err) {
      onError(errorText(err));
    }
  }
</script>

<div class="composer-wrap">
  {#if editing}
    <div class="bar">
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z" /></svg>
      <div class="bar-text"><strong>{t("comp.editing")}</strong><span class="muted">{t("comp.editHint")}</span></div>
      <button type="button" class="x" aria-label={t("comp.cancelEdit")} onclick={() => (editing = null)}>✕</button>
    </div>
  {:else if reply}
    <div class="bar">
      <svg class="flip-rtl" viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 14L4 9l5-5" /><path d="M4 9h10a6 6 0 0 1 6 6v5" /></svg>
      <div class="bar-text"><strong>{t("comp.replyingTo", { name: reply.name })}</strong><span class="muted quote" dir="auto">{reply.text}</span></div>
      <button type="button" class="x" aria-label={t("comp.cancelReply")} onclick={() => (reply = null)}>✕</button>
    </div>
  {/if}
  {#if mention && suggestions.length}
    <div class="mentions" role="listbox" aria-label={t("comp.mention")}>
      {#each suggestions as m, i (m.id)}
        <button type="button" role="option" aria-selected={i === mention.sel} class:sel={i === mention.sel}
          onmousedown={(e) => { e.preventDefault(); pickMention(m); }}>
          <Avatar id={m.id} name={m.name} size={22} /> <bdi>{m.name}</bdi>
        </button>
      {/each}
    </div>
  {/if}
  <form class="composer" onsubmit={(e) => { e.preventDefault(); submit(); }}>
    <button type="button" class="tool" title={t("comp.sendFiles")} aria-label={t("comp.sendFiles")} onclick={onPickFiles}>
      <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2"><path d="M21.4 11.1 12.2 20.3a6 6 0 0 1-8.5-8.5l9.2-9.2a4 4 0 0 1 5.7 5.7l-9.2 9.2a2 2 0 0 1-2.8-2.8l8.5-8.5" /></svg>
    </button>
    <textarea bind:this={input} bind:value={text} rows="1" dir="auto" {placeholder} onkeydown={onKey} oninput={onInput} onpaste={onPaste}
      onblur={() => setTimeout(() => (mention = null), 150)}></textarea>
    <span class="emoji-at">
      <button type="button" class="tool" title={t("comp.emoji")} aria-label={t("comp.emoji")} onclick={() => (emoji = !emoji)}>
        <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="9" /><path d="M8.5 14.5s1.3 2 3.5 2 3.5-2 3.5-2M9 9.5h.01M15 9.5h.01" /></svg>
      </button>
      {#if emoji}<EmojiPicker align="end" onClose={() => (emoji = false)} onPick={(e) => { emoji = false; insert(e); }} />{/if}
    </span>
    <button type="submit" class="primary" disabled={!text.trim()}>{editing ? t("common.save") : t("comp.send")}</button>
  </form>
</div>

<style>
  .composer-wrap { position: relative; background: var(--panel); box-shadow: 0 -1px 0 var(--line), 0 -4px 14px rgba(90, 60, 10, 0.05); }
  .composer { display: flex; gap: 6px; align-items: flex-end; padding: 12px 20px; }
  .composer textarea {
    flex: 1; resize: none; font-family: inherit; font-size: 14px; max-height: 160px; line-height: 1.4;
    border-radius: 20px; padding: 9px 16px; background: var(--bg); border-color: transparent;
  }
  .tool { border: 0; background: none; color: var(--muted); padding: 8px; border-radius: 8px; display: grid; }
  .tool:hover { background: var(--accent-soft); color: var(--accent-strong); }
  .primary:disabled { opacity: 0.5; }
  .emoji-at { position: relative; display: grid; }
  .bar { display: flex; align-items: center; gap: 10px; padding: 8px 20px 0; color: var(--accent-strong); }
  .bar-text { flex: 1; min-width: 0; display: flex; flex-direction: column; font-size: 12.5px; border-inline-start: 3px solid var(--accent); padding-inline-start: 8px; }
  .bar-text strong { color: var(--text); }
  .quote { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .x { border: 0; background: none; color: var(--muted); padding: 4px 8px; border-radius: 6px; }
  .x:hover { background: var(--raised); }
  .mentions {
    position: absolute; bottom: 100%; inset-inline-start: 56px; z-index: 20; min-width: 220px; padding: 4px; margin-bottom: 4px;
    background: var(--panel); border: 1px solid var(--line); border-radius: 10px; box-shadow: 0 8px 30px rgba(0, 0, 0, 0.18);
    display: flex; flex-direction: column;
  }
  .mentions button { display: flex; align-items: center; gap: 8px; border: 0; background: none; padding: 6px 8px; border-radius: 7px; text-align: start; }
  .mentions button.sel, .mentions button:hover { background: var(--accent-soft); }
</style>
