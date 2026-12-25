import { defineConfig, mergeConfig } from "vite";
import app from "./vite.config";

// The page of tools/latency-probe, built from here to measure this same viewer
// with these same dependencies.
export default mergeConfig(
  app,
  defineConfig({
    root: "../../tools/latency-probe/ui",
    build: { outDir: "../dist", emptyOutDir: true },
  }),
);
