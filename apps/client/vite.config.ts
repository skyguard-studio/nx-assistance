import { defineConfig } from "vite";

export default defineConfig({
  build: {
    // WebView2 is always recent, and the content policy forbids inline scripts
    // and images.
    target: "esnext",
    modulePreload: { polyfill: false },
    assetsInlineLimit: 0,
    rollupOptions: { input: ["index.html", "notice.html"] },
  },
});
