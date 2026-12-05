<script lang="ts">
  import { errorText, t } from "$lib/i18n/index.svelte";
  import Avatar from "$lib/Avatar.svelte";
  import { addGroupMembers, createGroup, osLabel, type Group, type Peer } from "$lib/api";

  /** Without `group`: create a new group. With it: add people to that group. */
  let { peers, group = null, onDone, onClose }: {
    peers: Peer[]; group?: Group | null; onDone: (g: Group) => void; onClose: () => void;
  } = $props();

  let name = $state("");
  let picked = $state<string[]>([]);
  /** Adding people: they also get the last 30 days of messages. */
  let shareHistory = $state(true);
  let error = $state("");
  let busy = $state(false);

  const MAX = 16;
  // Only computers we've connected to before can be added (their identity is known).
  const choices = $derived(
    peers.filter((p) => (p.known || p.online) && !group?.members.some((m) => m.id === p.id)),
  );
  const total = $derived((group?.members.length ?? 1) + picked.length);

  function toggle(id: string) {
    picked = picked.includes(id) ? picked.filter((x) => x !== id) : [...picked, id];
  }

  async function submit() {
    error = "";
    busy = true;
    try {
      onDone(group ? await addGroupMembers(group.id, picked, shareHistory) : await createGroup(name, picked));
    } catch (e) {
      error = errorText(e);
    } finally {
      busy = false;
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") onClose();
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="backdrop" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) onClose(); }}>
  <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="gd-title">
  <form onsubmit={(e) => { e.preventDefault(); submit(); }}>
    <h2 id="gd-title">{group ? t("gd.addTo", { name: group.name }) : t("gd.new")}</h2>
    {#if !group}
      <!-- svelte-ignore a11y_autofocus -->
      <input placeholder={t("gd.name")} dir="auto" bind:value={name} maxlength="64" autofocus />
    {/if}
    <div class="muted small">{t("gd.pick", { n: total, max: MAX })}</div>
    <ul>
      {#each choices as p (p.id)}
        <li>
          <label class:off={!p.online}>
            <input type="checkbox" checked={picked.includes(p.id)} onchange={() => toggle(p.id)}
              disabled={!picked.includes(p.id) && total >= MAX} />
            <Avatar id={p.id} size={28} online={p.online} />
            <span class="who">
              <span dir="auto">{p.name}</span>
              <span class="muted small">{p.online ? `${p.ip} · ${osLabel(p.os)}` : t("gd.offline")}</span>
            </span>
          </label>
        </li>
      {:else}
        <li class="muted small none">{t("gd.noOne")}</li>
      {/each}
    </ul>
    {#if group}
      <label class="history small">
        <input type="checkbox" bind:checked={shareHistory} />
        {t("gd.history")}
      </label>
    {/if}
    {#if error}<div class="error small">{error}</div>{/if}
    <div class="actions">
      <button type="button" class="ghost" onclick={onClose}>{t("common.cancel")}</button>
      <button type="submit" class="primary" disabled={busy || picked.length === 0 || (!group && !name.trim())}>
        {group ? t("gd.add") : t("gd.create")}
      </button>
    </div>
  </form>
  </div>
</div>

<style>
  .backdrop {
    position: fixed; inset: 0; z-index: 50; display: grid; place-items: center;
    background: rgba(0, 0, 0, 0.35);
  }
  .dialog { display: contents; }
  .history { display: flex; align-items: center; gap: 8px; }
  form {
    width: min(440px, 92vw); max-height: 80vh; display: flex; flex-direction: column; gap: 10px;
    background: var(--panel); border: 1px solid var(--line); border-radius: 14px; padding: 20px;
    box-shadow: 0 12px 40px rgba(0, 0, 0, 0.3);
  }
  ul { list-style: none; margin: 0; padding: 0; overflow: auto; min-height: 60px; border: 1px solid var(--line); border-radius: 8px; }
  li + li { border-top: 1px solid var(--line); }
  label { display: flex; align-items: center; gap: 10px; padding: 8px 10px; cursor: pointer; }
  label:hover { background: var(--bg); }
  label.off .who > span:first-child { color: var(--muted); }
  .who { display: flex; flex-direction: column; min-width: 0; }
  .none { padding: 14px; text-align: center; }
  .error { color: var(--err); }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 4px; }
  .primary:disabled { opacity: 0.5; }
</style>
