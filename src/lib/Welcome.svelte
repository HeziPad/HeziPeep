<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import Avatar from "$lib/Avatar.svelte";
  import ProfileEditor from "$lib/ProfileEditor.svelte";
  import { colorOf, saveSettings, type SelfInfo, type Settings } from "$lib/api";

  let { me, settings, onDone }: { me: SelfInfo; settings: Settings; onDone: (s: Settings) => void } = $props();

  const STEPS = ["Welcome", "You", "Picture", "Folders", "Ready"];
  let step = $state(0);
  // svelte-ignore state_referenced_locally
  let name = $state(settings.display_name);
  // svelte-ignore state_referenced_locally
  let color = $state(settings.color || colorOf(me.id, ""));
  // svelte-ignore state_referenced_locally
  let avatar = $state(settings.avatar);
  // svelte-ignore state_referenced_locally
  let downloads = $state(settings.download_dir);
  // svelte-ignore state_referenced_locally
  let recordings = $state(settings.recordings_dir);
  let error = $state("");
  let saving = $state(false);

  const canNext = $derived(step !== 1 || name.trim().length > 0);

  async function finish(skip: boolean) {
    saving = true;
    error = "";
    try {
      const cur = settings;
      const s = await saveSettings(
        skip
          ? { ...cur, onboarded: true }
          : { ...cur, display_name: name, color, avatar, download_dir: downloads, recordings_dir: recordings, onboarded: true },
      );
      onDone(s);
    } catch (e) {
      error = String(e);
      saving = false;
    }
  }

  function next() {
    if (!canNext) return;
    if (step < STEPS.length - 1) step++;
    else finish(false);
  }

  async function choose(which: "downloads" | "recordings") {
    const dir = await open({
      directory: true,
      title: which === "downloads" ? "Folder for received files" : "Folder for recordings",
      defaultPath: which === "downloads" ? downloads || me.download_dir : recordings || me.recordings_dir,
    });
    if (typeof dir !== "string") return;
    if (which === "downloads") downloads = dir;
    else recordings = dir;
  }

  function keydown(e: KeyboardEvent) {
    if (e.key === "Enter" && !(e.target instanceof HTMLButtonElement) && !(e.target instanceof HTMLTextAreaElement)) {
      e.preventDefault();
      next();
    }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div class="backdrop" role="dialog" aria-modal="true" aria-label="Welcome to HeziPeep" tabindex="-1" onkeydown={keydown}>
  <div class="sheet" style:--c={colorOf(me.id, color)}>
    <ol class="steps" aria-label="Steps">
      {#each STEPS as s, i (s)}
        <li class:done={i < step} class:now={i === step} aria-current={i === step ? "step" : undefined}>
          <span class="bullet">{i < step ? "✓" : i + 1}</span><span class="label">{s}</span>
        </li>
      {/each}
    </ol>

    <div class="body">
      {#key step}
        <div class="page">
          {#if step === 0}
            <div class="hero">
              <div class="bubble"><Avatar id={me.id} name={name} color={colorOf(me.id, color)} avatar="b:chick" size={92} /></div>
              <h1>Welcome to HeziPeep</h1>
              <p class="muted lead">Chat, send files, call and share your screen with the computers around you. No internet, no accounts: everything stays on your network.</p>
              <p class="muted small">Let's set you up. It takes less than a minute.</p>
            </div>
          {:else if step === 1}
            <h2>What should people call you?</h2>
            <p class="muted">Pick a name and a color. You can change both any time.</p>
            <ProfileEditor meId={me.id} bind:name bind:color bind:avatar part="name" />
          {:else if step === 2}
            <h2>Choose a picture</h2>
            <p class="muted">Upload a photo or pick one of these. Your color shows behind it.</p>
            <ProfileEditor meId={me.id} bind:name bind:color bind:avatar part="picture" />
          {:else if step === 3}
            <h2>Where should things go?</h2>
            <p class="muted">The usual folders are fine for most people.</p>
            <div class="folders">
              <div class="folder">
                <div class="ficon">⬇</div>
                <div class="ftext">
                  <strong>Files people send you</strong>
                  <div class="muted small path">{downloads || me.download_dir}</div>
                </div>
                <button type="button" class="ghost" onclick={() => choose("downloads")}>Change…</button>
                {#if downloads}<button type="button" class="link" onclick={() => (downloads = "")}>Default</button>{/if}
              </div>
              <div class="folder">
                <div class="ficon">●</div>
                <div class="ftext">
                  <strong>Recordings of your screen shares</strong>
                  <div class="muted small path">{recordings || me.recordings_dir}</div>
                </div>
                <button type="button" class="ghost" onclick={() => choose("recordings")}>Change…</button>
                {#if recordings}<button type="button" class="link" onclick={() => (recordings = "")}>Default</button>{/if}
              </div>
            </div>
          {:else}
            <div class="hero">
              <div class="bubble"><Avatar id={me.id} {name} color={colorOf(me.id, color)} {avatar} size={92} online={true} /></div>
              <h1>You're all set, {name.trim()}!</h1>
              <p class="muted lead">Others on the network will see you like this. Here are some things to try:</p>
              <ul class="tips">
                <li><strong>Click someone</strong> on the left to chat, call or share your screen.</li>
                <li><strong>Drop files</strong> into a chat to send them, as big as you like.</li>
                <li><strong>Make a group</strong> to talk with several people at once.</li>
                <li><strong>Click your picture</strong> any time to change how you look.</li>
              </ul>
            </div>
          {/if}
        </div>
      {/key}
    </div>

    {#if error}<p class="error">{error}</p>{/if}
    <footer>
      {#if step === 0}
        <button type="button" class="link" onclick={() => finish(true)} disabled={saving}>Skip for now</button>
      {:else}
        <button type="button" class="ghost" onclick={() => step--} disabled={saving}>Back</button>
      {/if}
      <span class="grow"></span>
      <button type="button" class="primary go" onclick={next} disabled={!canNext || saving}>
        {step === 0 ? "Get started" : step === STEPS.length - 1 ? (saving ? "Saving…" : "Start using HeziPeep") : "Next"}
      </button>
    </footer>
  </div>
</div>

<style>
  .backdrop {
    position: fixed; inset: 0; z-index: 80; display: grid; place-items: center; padding: 20px;
    background: color-mix(in srgb, var(--bg) 55%, transparent); backdrop-filter: blur(6px);
    animation: fade 0.25s ease-out;
  }
  .sheet {
    width: min(620px, 100%); max-height: calc(100vh - 40px); display: flex; flex-direction: column;
    background: var(--panel); border: 1px solid var(--line); border-radius: 18px; overflow: hidden;
    box-shadow: 0 24px 80px rgba(0, 0, 0, 0.25);
    animation: rise 0.35s cubic-bezier(0.2, 0.9, 0.3, 1.2);
  }
  .steps { display: flex; gap: 4px; list-style: none; margin: 0; padding: 14px 18px; border-bottom: 1px solid var(--line); }
  .steps li { flex: 1; display: flex; align-items: center; gap: 6px; color: var(--muted); font-size: 12px; min-width: 0; }
  .bullet {
    width: 20px; height: 20px; border-radius: 50%; display: grid; place-items: center; flex: none;
    border: 1.5px solid var(--line); font-size: 11px; font-weight: 700;
  }
  .steps li.now { color: var(--text); font-weight: 600; }
  .steps li.now .bullet, .steps li.done .bullet { background: var(--c); border-color: var(--c); color: #fff; }
  .label { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .body { padding: 22px 28px 8px; overflow: auto; min-height: 360px; }
  .page { animation: slide 0.25s ease-out; display: flex; flex-direction: column; gap: 6px; }
  h1 { margin: 14px 0 6px; font-size: 24px; }
  h2 { margin: 0; }
  .page > p { margin: 0 0 12px; }
  .hero { text-align: center; display: flex; flex-direction: column; align-items: center; padding-top: 6px; }
  .hero p { margin: 4px 0; max-width: 440px; }
  .lead { font-size: 15px; }
  .bubble { animation: bob 3s ease-in-out infinite; filter: drop-shadow(0 8px 18px color-mix(in srgb, var(--c) 40%, transparent)); }
  .tips { text-align: left; margin: 14px 0 0; padding: 0; list-style: none; display: grid; gap: 8px; }
  .tips li { padding: 10px 14px; border-radius: 10px; background: var(--bg); }
  .folders { display: grid; gap: 10px; margin-top: 6px; }
  .folder { display: flex; align-items: center; gap: 12px; padding: 12px 14px; border: 1px solid var(--line); border-radius: 12px; }
  .ficon {
    width: 36px; height: 36px; border-radius: 10px; display: grid; place-items: center; flex: none;
    background: color-mix(in srgb, var(--c) 15%, var(--panel)); color: var(--c); font-size: 16px;
  }
  .ftext { flex: 1; min-width: 0; }
  .path { word-break: break-all; }
  footer { display: flex; align-items: center; gap: 10px; padding: 14px 18px; border-top: 1px solid var(--line); }
  .grow { flex: 1; }
  .go { background: var(--c); border-color: var(--c); min-width: 110px; }
  .error { color: var(--err); margin: 0; padding: 0 28px; }
  @keyframes fade { from { opacity: 0; } }
  @keyframes rise { from { opacity: 0; transform: translateY(16px) scale(0.98); } }
  @keyframes slide { from { opacity: 0; transform: translateX(14px); } }
  @keyframes bob { 50% { transform: translateY(-6px); } }
  @media (prefers-reduced-motion: reduce) {
    .backdrop, .sheet, .page, .bubble { animation: none; }
  }
</style>
