import { defineConfig } from "vite";

export default defineConfig({
  // WebView2 is always recent, and the content policy forbids inline scripts.
  build: { target: "esnext", modulePreload: { polyfill: false } },
});
