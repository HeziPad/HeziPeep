<script lang="ts">
  import { errorText, t } from "$lib/i18n/index.svelte";
  import ProfileEditor from "$lib/ProfileEditor.svelte";
  import { colorOf, renameGroup, setGroupLooks, type Group } from "$lib/api";

  let { group, onClose, onSaved }: { group: Group; onClose: () => void; onSaved: () => void } = $props();

  // svelte-ignore state_referenced_locally
  let name = $state(group.name);
  // svelte-ignore state_referenced_locally
  let color = $state(group.color || colorOf(group.id, ""));
  // svelte-ignore state_referenced_locally
  let avatar = $state(group.avatar);
  let error = $state("");
  let saving = $state(false);

  async function save(e: Event) {
    e.preventDefault();
    saving = true;
    error = "";
    try {
      if (name.trim() !== group.name) await renameGroup(group.id, name);
      if (color !== (group.color || colorOf(group.id, "")) || avatar !== group.avatar) await setGroupLooks(group.id, color, avatar);
      onSaved();
    } catch (err) {
      error = errorText(err);
      saving = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === "Escape" && onClose()} />
<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="backdrop" onclick={(e) => e.target === e.currentTarget && onClose()}>
  <form class="sheet" aria-label={t("glooks.edit")} onsubmit={save}>
    <h2>{t("glooks.edit")}</h2>
    <ProfileEditor group meId={group.id} bind:name bind:color bind:avatar />
    <small class="muted">{t("glooks.note")}</small>
    {#if error}<p class="error">{error}</p>{/if}
    <footer>
      <button type="button" class="ghost" onclick={onClose}>{t("common.cancel")}</button>
      <button type="submit" class="primary" disabled={saving || !name.trim()}>{saving ? t("prof.saving") : t("common.save")}</button>
    </footer>
  </form>
</div>

<style>
  .backdrop { position: fixed; inset: 0; z-index: 70; display: grid; place-items: center; padding: 20px; background: rgba(0, 0, 0, 0.35); }
  .sheet {
    width: min(520px, 100%); max-height: calc(100vh - 40px); overflow: auto; display: flex; flex-direction: column; gap: 16px;
    background: var(--panel); border: 1px solid var(--line); border-radius: 16px; padding: 22px 24px; box-shadow: 0 24px 80px rgba(0, 0, 0, 0.3);
  }
  footer { display: flex; justify-content: flex-end; gap: 8px; }
  .error { color: var(--err); margin: 0; }
</style>
