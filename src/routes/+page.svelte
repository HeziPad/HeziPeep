<script lang="ts">
  import { onMount } from "svelte";
  import {
    getPeers, getSelf, getSettings, onPeers, osLabel, rescan, saveSettings, seen, viaLabel,
    type Peer, type SelfInfo, type Settings,
  } from "$lib/api";

  let me = $state<SelfInfo | null>(null);
  let peers = $state<Peer[]>([]);
  let selectedId = $state<string | null>(null);
  let showSettings = $state(false);
  let filter = $state("");

  // settings form
  let form = $state({ name: "", ranges: "", manual: "", ttl: 1 });
  let formError = $state("");
  let saving = $state(false);
  let saved = $state(false);
  let scanning = $state(false);

  const selected = $derived(peers.find((p) => p.id === selectedId) ?? null);
  const online = $derived(peers.filter((p) => p.online).length);
  const shown = $derived(
    filter.trim()
      ? peers.filter((p) => (p.name + " " + p.ip).toLowerCase().includes(filter.trim().toLowerCase()))
      : peers,
  );

  function fillForm(s: Settings) {
    form = {
      name: s.display_name,
      ranges: s.scan_ranges.join("\n"),
      manual: s.manual_peers.join("\n"),
      ttl: s.multicast_ttl,
    };
  }

  const lines = (t: string) => t.split("\n").map((l) => l.trim()).filter(Boolean);

  async function save(e: Event) {
    e.preventDefault();
    saving = true;
    formError = "";
    saved = false;
    try {
      const s = await saveSettings({
        display_name: form.name,
        scan_ranges: lines(form.ranges),
        manual_peers: lines(form.manual),
        multicast_ttl: Number(form.ttl) || 1,
      });
      fillForm(s);
      me = await getSelf();
      saved = true;
      setTimeout(() => (saved = false), 2500);
    } catch (err) {
      formError = String(err);
    } finally {
      saving = false;
    }
  }

  async function scanNow() {
    scanning = true;
    await rescan();
    setTimeout(() => (scanning = false), 1500);
  }

  onMount(() => {
    let unlisten: (() => void) | undefined;
    (async () => {
      me = await getSelf();
      fillForm(await getSettings());
      peers = await getPeers();
      unlisten = await onPeers((p) => (peers = p));
    })();
    // Local IPs can change (Wi-Fi, cable); refresh them now and then.
    const t = setInterval(async () => (me = await getSelf()), 15000);
    return () => {
      unlisten?.();
      clearInterval(t);
    };
  });
</script>

<div class="app">
  <aside>
    <header class="me">
      <div class="avatar self">{me?.name.slice(0, 1).toUpperCase() ?? "?"}</div>
      <div class="me-text">
        <div class="me-name">{me?.name ?? "…"}</div>
        <div class="muted small">
          {#if me}
            {me.ips[0] ?? "No network"} · UDP {me.port}{me.profile ? ` · profile ${me.profile}` : ""}
          {/if}
        </div>
      </div>
      <button class="icon" title="Settings" aria-label="Settings" class:active={showSettings}
        onclick={() => (showSettings = !showSettings)}>
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2">
          <circle cx="12" cy="12" r="3" />
          <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
        </svg>
      </button>
    </header>

    <div class="list-head">
      <span>Computers <span class="muted">· {online} online</span></span>
      <button class="link" onclick={scanNow} disabled={scanning}>{scanning ? "Searching…" : "Search again"}</button>
    </div>
    {#if peers.length > 6}
      <input class="filter" placeholder="Filter by name or IP" bind:value={filter} />
    {/if}

    <ul class="peers">
      {#each shown as p (p.id)}
        <li>
          <button class="peer" class:sel={p.id === selectedId} class:off={!p.online}
            onclick={() => { selectedId = p.id; showSettings = false; }}>
            <div class="avatar">{p.name.slice(0, 1).toUpperCase()}<span class="dot" class:on={p.online}></span></div>
            <div class="peer-text">
              <div class="peer-name">{p.name}</div>
              <div class="muted small">{p.ip} · {osLabel(p.os)}</div>
            </div>
          </button>
        </li>
      {/each}
    </ul>

    {#if peers.length === 0}
      <div class="empty">
        <div class="pulse"></div>
        <p><strong>Looking for other computers…</strong></p>
        <p class="muted small">
          Start HeziBoop on another computer. Computers on this network show up by themselves.
          For computers on other subnets, add their IP range in
          <button class="link inline" onclick={() => (showSettings = true)}>Settings</button>.
        </p>
      </div>
    {/if}
  </aside>

  <main>
    {#if showSettings}
      <form class="settings" onsubmit={save}>
        <h2>Settings</h2>

        <label>
          <span>Your name</span>
          <input bind:value={form.name} maxlength="64" required />
          <small class="muted">Other computers see you by this name.</small>
        </label>

        <label>
          <span>IP ranges on other subnets</span>
          <textarea rows="4" bind:value={form.ranges} placeholder={"10.0.2.0/24\n192.168.20.10-192.168.20.60"}></textarea>
          <small class="muted">One per line. HeziBoop checks these addresses every 5 minutes. Ranges can be up to a /16 (65,536 addresses).</small>
        </label>

        <label>
          <span>Specific computers</span>
          <textarea rows="3" bind:value={form.manual} placeholder={"10.0.5.20\nreception-pc\n10.0.6.4:45455"}></textarea>
          <small class="muted">One per line: an IP address or computer name, optionally with a port. Checked every 10 seconds.</small>
        </label>

        <label class="narrow">
          <span>Multicast hops</span>
          <input type="number" min="1" max="32" bind:value={form.ttl} />
          <small class="muted">Leave at 1 unless your routers forward multicast between subnets.</small>
        </label>

        {#if formError}<p class="error">{formError}</p>{/if}
        <div class="actions">
          <button type="submit" class="primary" disabled={saving}>{saving ? "Saving…" : "Save"}</button>
          {#if saved}<span class="ok">Saved</span>{/if}
        </div>

        {#if me}
          <section class="about">
            <h3>This computer</h3>
            <dl>
              <dt>Device ID</dt><dd class="mono">{me.id}</dd>
              <dt>Fingerprint</dt><dd class="mono">{me.fingerprint}</dd>
              <dt>Addresses</dt><dd>{me.ips.join(", ") || "None"}</dd>
              <dt>Discovery port</dt><dd>UDP {me.port}</dd>
            </dl>
            <small class="muted">If other computers can't find this one, allow UDP ports 45454–45457 through its firewall.</small>
          </section>
        {/if}
      </form>
    {:else if selected}
      <div class="detail">
        <div class="detail-head">
          <div class="avatar big">{selected.name.slice(0, 1).toUpperCase()}</div>
          <div>
            <h2>{selected.name}</h2>
            <div class="status" class:on={selected.online}>
              {selected.online ? "Online" : `Offline · last seen ${seen(selected.last_seen_secs)}`}
            </div>
          </div>
        </div>
        <dl>
          <dt>Address</dt><dd class="mono">{selected.addr}</dd>
          <dt>System</dt><dd>{osLabel(selected.os)}</dd>
          <dt>Found by</dt><dd>{viaLabel[selected.via]}</dd>
          <dt>Device ID</dt><dd class="mono">{selected.id}</dd>
        </dl>
        <div class="soon">
          <button disabled>Message</button>
          <button disabled>Send file</button>
          <button disabled>Call</button>
          <button disabled>Share screen</button>
          <p class="muted small">Chat, files, calls and screen sharing are being built next.</p>
        </div>
      </div>
    {:else}
      <div class="placeholder muted">
        {peers.length ? "Pick a computer on the left." : "Other computers running HeziBoop will appear on the left."}
      </div>
    {/if}
  </main>
</div>

<style>
  :global(:root) {
    --bg: #f6f7f9;
    --panel: #ffffff;
    --line: #e3e6ea;
    --text: #1c2026;
    --muted: #69717d;
    --accent: #2f6fde;
    --accent-soft: #e6eefc;
    --ok: #1f9d55;
    --err: #c62f2f;
    font-family: system-ui, -apple-system, "Segoe UI", Ubuntu, sans-serif;
    font-size: 14px;
    color: var(--text);
    background: var(--bg);
  }
  @media (prefers-color-scheme: dark) {
    :global(:root) {
      --bg: #15181c;
      --panel: #1d2126;
      --line: #2c3238;
      --text: #e7e9ec;
      --muted: #949ca7;
      --accent: #5b92f0;
      --accent-soft: #23324a;
      --ok: #3cc47c;
      --err: #f07070;
    }
  }
  :global(body) { margin: 0; }
  :global(*) { box-sizing: border-box; }

  .app { display: grid; grid-template-columns: 300px 1fr; height: 100vh; }
  aside { background: var(--panel); border-right: 1px solid var(--line); display: flex; flex-direction: column; min-height: 0; }
  main { overflow: auto; padding: 28px 32px; }

  .muted { color: var(--muted); }
  .small { font-size: 12px; }
  .mono { font-family: ui-monospace, "Cascadia Mono", "DejaVu Sans Mono", monospace; font-size: 12.5px; }

  button { font: inherit; color: inherit; cursor: pointer; }
  button:disabled { cursor: default; }

  .me { display: flex; align-items: center; gap: 10px; padding: 14px; border-bottom: 1px solid var(--line); }
  .me-text { flex: 1; min-width: 0; }
  .me-name { font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .icon { border: 0; background: none; padding: 6px; border-radius: 6px; color: var(--muted); display: grid; }
  .icon:hover, .icon.active { background: var(--accent-soft); color: var(--accent); }

  .avatar {
    position: relative; flex: none; width: 34px; height: 34px; border-radius: 50%;
    display: grid; place-items: center; font-weight: 600;
    background: var(--accent-soft); color: var(--accent);
  }
  .avatar.self { background: var(--accent); color: #fff; }
  .avatar.big { width: 52px; height: 52px; font-size: 22px; }
  .dot {
    position: absolute; right: -1px; bottom: -1px; width: 11px; height: 11px; border-radius: 50%;
    background: var(--muted); border: 2px solid var(--panel);
  }
  .dot.on { background: var(--ok); }

  .list-head { display: flex; justify-content: space-between; align-items: center; padding: 14px 14px 6px; font-weight: 600; font-size: 13px; }
  .link { border: 0; background: none; color: var(--accent); padding: 0; font-size: 12.5px; }
  .link:disabled { color: var(--muted); }
  .link.inline { font-size: inherit; }
  .filter { margin: 4px 14px 8px; }

  .peers { list-style: none; margin: 0; padding: 0 6px; overflow: auto; flex: 1; }
  .peer {
    width: 100%; display: flex; align-items: center; gap: 10px; padding: 8px; border: 0;
    border-radius: 8px; background: none; text-align: left;
  }
  .peer:hover { background: var(--bg); }
  .peer.sel { background: var(--accent-soft); }
  .peer.off .peer-name { color: var(--muted); }
  .peer-text { min-width: 0; }
  .peer-name { font-weight: 500; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }

  .empty { padding: 20px 20px 28px; text-align: center; }
  .empty p { margin: 6px 0; }
  .pulse {
    width: 14px; height: 14px; margin: 6px auto 14px; border-radius: 50%; background: var(--accent);
    animation: pulse 1.8s ease-out infinite;
  }
  @keyframes pulse {
    0% { box-shadow: 0 0 0 0 color-mix(in srgb, var(--accent) 50%, transparent); }
    100% { box-shadow: 0 0 0 18px transparent; }
  }
  @media (prefers-reduced-motion: reduce) { .pulse { animation: none; } }

  .placeholder { height: 100%; display: grid; place-items: center; }

  h2 { margin: 0 0 4px; font-size: 20px; }
  h3 { margin: 0 0 10px; font-size: 14px; }
  dl { display: grid; grid-template-columns: 130px 1fr; gap: 8px 16px; margin: 20px 0; }
  dt { color: var(--muted); }
  dd { margin: 0; word-break: break-all; }

  .detail-head { display: flex; gap: 14px; align-items: center; }
  .status { color: var(--muted); }
  .status.on { color: var(--ok); }
  .soon { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; padding-top: 16px; border-top: 1px solid var(--line); }
  .soon p { width: 100%; margin: 4px 0 0; }
  .soon button, .primary {
    padding: 8px 14px; border-radius: 8px; border: 1px solid var(--line); background: var(--panel);
  }
  .soon button:disabled { opacity: 0.55; }

  .settings { max-width: 560px; display: flex; flex-direction: column; gap: 18px; }
  label { display: flex; flex-direction: column; gap: 6px; }
  label > span { font-weight: 600; }
  label.narrow input { width: 90px; }
  input, textarea {
    font: inherit; color: var(--text); background: var(--panel); border: 1px solid var(--line);
    border-radius: 8px; padding: 8px 10px;
  }
  textarea { resize: vertical; font-family: ui-monospace, "Cascadia Mono", "DejaVu Sans Mono", monospace; font-size: 13px; }
  input:focus, textarea:focus, button:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
  .primary { background: var(--accent); color: #fff; border-color: var(--accent); font-weight: 600; }
  .primary:disabled { opacity: 0.7; }
  .actions { display: flex; align-items: center; gap: 12px; }
  .ok { color: var(--ok); }
  .error { color: var(--err); margin: 0; }
  .about { border-top: 1px solid var(--line); padding-top: 18px; }
  .about dl { margin: 0 0 10px; }
</style>
