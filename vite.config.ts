import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// The web UI lives in ui/ and is bundled into dist/ for Tauri.
export default defineConfig({
  root: "ui",
  plugins: [react()],
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build: { outDir: "../dist", emptyOutDir: true, target: "safari16" },
});
