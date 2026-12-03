// Tauri doesn't have a Node.js server to do proper SSR
// so we use adapter-static with a fallback to index.html to put the site in SPA mode
// See: https://svelte.dev/docs/kit/single-page-apps
// See: https://v2.tauri.app/start/frontend/sveltekit/ for more info
export const ssr = false;

// Bundled fonts (no network): Nunito for Latin, Varela Round for Hebrew (the browser picks it per
// letter, since Nunito has no Hebrew).
import "@fontsource-variable/nunito";
import "@fontsource/varela-round/hebrew-400.css";
