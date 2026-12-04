import { defineConfig } from "vite";
import { sveltekit } from "@sveltejs/kit/vite";
// @ts-expect-error type error without @types/node package
import process from "node:process";
const host = process.env.TAURI_DEV_HOST;

/**
 * Dev only. The app's window (WebKitGTK) can ask for a component's CSS before the dev server has
 * compiled the component in this session; vite-plugin-svelte then fails ("failed to load virtual
 * css module") and that component shows unstyled. Compile the component first.
 */
/** @type {import("vite").Plugin} */
const svelteCssAfterJs = {
  name: "peeps:svelte-css-after-js",
  apply: "serve",
  configureServer(server) {
    server.middlewares.use(async (req, _res, next) => {
      const url = /** @type {{ url?: string }} */ (req).url ?? "";
      if (url.includes("?svelte&type=style")) {
        try {
          // Deduped with a compile already under way; cached afterwards.
          await server.environments.client.transformRequest(url.split("?")[0]);
        } catch {
          // vite-plugin-svelte reports it as before.
        }
      }
      next();
    });
  },
};

// https://vite.dev/config/
export default defineConfig(() => ({
  plugins: [svelteCssAfterJs, sveltekit()],

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1420,
    strictPort: true,
    host: host || "127.0.0.1",
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));
