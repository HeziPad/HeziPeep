<script lang="ts">
  import { errorText, t } from "$lib/i18n/index.svelte";
  import Avatar from "$lib/Avatar.svelte";
  import Cropper from "$lib/Cropper.svelte";
  import { BUILTIN } from "$lib/avatars";
  import { PALETTE, colorOf, setCustomAvatar } from "$lib/api";

  let {
    meId,
    name = $bindable(),
    color = $bindable(),
    avatar = $bindable(),
    part = "both",
    subtitle = "",
    group = false,
  }: {
    meId: string;
    name: string;
    color: string;
    avatar: string;
    /** Which part to show: name and color, the picture, or both. */
    part?: "name" | "picture" | "both";
    /** Second line of the preview card. */
    subtitle?: string;
    /** Editing a group's look (group-shaped pictures, other wording). */
    group?: boolean;
  } = $props();

  let cropping = $state<File | null>(null);
  let error = $state("");
  /** A photo made in this session or before, so it stays choosable after picking something else. */
  let ownPhoto = $state(avatar.startsWith("c:") ? avatar : "");
  let fileInput = $state<HTMLInputElement>();
  const shownColor = $derived(colorOf(meId, color));

  function pickFile(e: Event) {
    const f = (e.currentTarget as HTMLInputElement).files?.[0];
    (e.currentTarget as HTMLInputElement).value = "";
    if (f) {
      error = "";
      cropping = f;
    }
  }

  async function cropped(jpeg: Uint8Array) {
    try {
      const key = await setCustomAvatar(jpeg);
      ownPhoto = key;
      avatar = key;
      cropping = null;
    } catch (e) {
      error = errorText(e);
    }
  }
</script>

<div class="editor">
  <div class="card" style:--c={shownColor}>
    <Avatar {group} id={meId} name={name || "?"} {color} {avatar} size={64} online={group ? undefined : true} />
    <div class="card-text">
      <div class="card-name" dir="auto">{name.trim() || (group ? t("pe.groupName") : t("pe.yourName"))}</div>
      <div class="muted small">{subtitle || (group ? t("pe.groupSees") : t("pe.othersSee"))}</div>
    </div>
  </div>

  {#if part !== "picture"}
    <label class="field">
      <span>{t("pe.name")}</span>
      <input bind:value={name} maxlength="64" dir="auto" placeholder={group ? t("pe.groupExample") : t("pe.nameExample")} />
    </label>
    <div class="field">
      <span>{t("pe.color")}</span>
      <div class="swatches" role="radiogroup" aria-label={t("pe.color")}>
        {#each PALETTE as c (c)}
          <button type="button" class="swatch" style:background={c} role="radio" aria-checked={shownColor === c}
            aria-label={c} class:sel={shownColor === c} onclick={() => (color = c)}></button>
        {/each}
        <label class="swatch custom" class:sel={!PALETTE.includes(shownColor)} title={t("pe.anyColor")}>
          <input type="color" value={shownColor} oninput={(e) => (color = (e.currentTarget as HTMLInputElement).value)} aria-label={t("pe.anyColor")} />
          <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round"><path d="M12 5v14M5 12h14" /></svg>
        </label>
      </div>
    </div>
  {/if}

  {#if part !== "name"}
    <div class="field">
      {#if part === "both"}<span>{t("pe.picture")}</span>{/if}
      {#if cropping}
        <Cropper file={cropping} onDone={cropped} onCancel={() => (cropping = null)} />
      {:else}
        <div class="pictures" role="radiogroup" aria-label={t("pe.picture")}>
          <button type="button" class="pic" role="radio" aria-checked={avatar === ""} class:sel={avatar === ""}
            title={t("pe.initials")} onclick={() => (avatar = "")}>
            <Avatar {group} id={meId} name={name || "?"} {color} avatar="" size={48} />
          </button>
          <button type="button" class="pic upload" title={t("pe.upload")} onclick={() => fileInput?.click()}>
            <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 16v3a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-3M12 4v12M7 9l5-5 5 5" /></svg>
            <span>{t("pe.photo")}</span>
          </button>
          {#if ownPhoto}
            <button type="button" class="pic" role="radio" aria-checked={avatar === ownPhoto} class:sel={avatar === ownPhoto}
              title={t("pe.yourPhoto")} onclick={() => (avatar = ownPhoto)}>
              <Avatar {group} id={meId} name={name || "?"} {color} avatar={ownPhoto} size={48} />
            </button>
          {/if}
          {#each BUILTIN as b (b.id)}
            <button type="button" class="pic" role="radio" aria-checked={avatar === `b:${b.id}`} class:sel={avatar === `b:${b.id}`}
              title={b.label} onclick={() => (avatar = `b:${b.id}`)}>
              <Avatar {group} id={meId} name={name || "?"} {color} avatar={`b:${b.id}`} size={48} />
            </button>
          {/each}
        </div>
        <input bind:this={fileInput} type="file" accept="image/png,image/jpeg,image/webp,image/gif,image/bmp" hidden onchange={pickFile} />
      {/if}
      {#if error}<p class="error small">{error}</p>{/if}
    </div>
  {/if}
</div>

<style>
  .editor { display: flex; flex-direction: column; gap: 16px; }
  .card {
    display: flex; align-items: center; gap: 14px; padding: 14px 16px; border-radius: 14px;
    background: color-mix(in srgb, var(--c) 12%, var(--panel)); border: 1px solid color-mix(in srgb, var(--c) 30%, var(--line));
  }
  .card-name { font-weight: 650; font-size: 17px; word-break: break-word; }
  .card-text { min-width: 0; }
  .field { display: flex; flex-direction: column; gap: 8px; }
  .field > span { font-weight: 600; }
  .swatches { display: flex; flex-wrap: wrap; gap: 8px; }
  .swatch {
    width: 28px; height: 28px; border-radius: 50%; border: 0; padding: 0; position: relative;
    box-shadow: 0 0 0 2px var(--panel), 0 0 0 3px transparent; transition: box-shadow 0.12s, transform 0.12s;
  }
  .swatch:hover { transform: scale(1.1); }
  .swatch.sel { box-shadow: 0 0 0 2px var(--panel), 0 0 0 4px var(--text); }
  .swatch.custom {
    display: grid; place-items: center; cursor: pointer; color: #fff;
    background: conic-gradient(#e0457b, #e07a1f, #8a8a1e, #3f9a3a, #1d8fb8, #7c5cff, #e0457b);
  }
  .swatch.custom input { position: absolute; inset: 0; opacity: 0; width: 100%; height: 100%; cursor: pointer; padding: 0; border: 0; }
  .pictures { display: grid; grid-template-columns: repeat(auto-fill, minmax(58px, 1fr)); gap: 6px; max-height: 320px; overflow: auto; padding: 4px; }
  .pic {
    border: 2px solid transparent; border-radius: 14px; background: none; padding: 3px; display: grid; place-items: center;
    transition: background 0.12s, border-color 0.12s;
  }
  .pic:hover { background: var(--bg); }
  .pic.sel { border-color: var(--text); }
  .pic.upload { width: 58px; height: 58px; justify-self: center; gap: 0; color: var(--muted); border: 2px dashed var(--line); font-size: 11px; }
  .pic.upload:hover { color: var(--text); border-color: var(--muted); }
  .error { color: var(--err); margin: 0; }
</style>
