<script lang="ts">
  import { errorText, t } from "$lib/i18n/index.svelte";
  import ProfileEditor from "$lib/ProfileEditor.svelte";
  import { colorOf, getSettings, saveSettings, type SelfInfo, type Settings } from "$lib/api";

  let { me, onClose, onSaved }: { me: SelfInfo; onClose: () => void; onSaved: (s: Settings) => void } = $props();

  // svelte-ignore state_referenced_locally
  let name = $state(me.name);
  // svelte-ignore state_referenced_locally
  let color = $state(me.color || colorOf(me.id, ""));
  // svelte-ignore state_referenced_locally
  let avatar = $state(me.avatar);
  let error = $state("");
  let saving = $state(false);

  async function save(e: Event) {
    e.preventDefault();
    saving = true;
    error = "";
    try {
      // Re-read so nothing changed elsewhere is undone.
      const cur = await getSettings();
      onSaved(await saveSettings({ ...cur, display_name: name, color, avatar }));
    } catch (err) {
      error = errorText(err);
      saving = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === "Escape" && onClose()} />
<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="backdrop" onclick={(e) => e.target === e.currentTarget && onClose()}>
  <form class="sheet" aria-label={t("prof.edit")} onsubmit={save}>
    <h2>{t("prof.title")}</h2>
    <ProfileEditor meId={me.id} bind:name bind:color bind:avatar />
    {#if error}<p class="error">{error}</p>{/if}
    <footer>
      <button type="button" class="ghost" onclick={onClose}>{t("common.cancel")}</button>
      <button type="submit" class="primary" disabled={saving || !name.trim()}>{saving ? t("prof.saving") : t("common.save")}</button>
    </footer>
  </form>
</div>

<style>
  .backdrop {
    position: fixed; inset: 0; z-index: 70; display: grid; place-items: center; padding: 20px;
    background: rgba(0, 0, 0, 0.35); animation: fade 0.15s ease-out;
  }
  .sheet {
    width: min(520px, 100%); max-height: calc(100vh - 40px); overflow: auto; display: flex; flex-direction: column; gap: 16px;
    background: var(--panel); border: 1px solid var(--line); border-radius: 16px; padding: 22px 24px;
    box-shadow: 0 24px 80px rgba(0, 0, 0, 0.3); animation: rise 0.2s ease-out;
  }
  footer { display: flex; justify-content: flex-end; gap: 8px; }
  .error { color: var(--err); margin: 0; }
  @keyframes fade { from { opacity: 0; } }
  @keyframes rise { from { opacity: 0; transform: translateY(10px); } }
  @media (prefers-reduced-motion: reduce) { .backdrop, .sheet { animation: none; } }
</style>
