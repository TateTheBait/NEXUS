// The browser demo: a static site in dist-demo/, separate from the desktop build.
import { rename } from "node:fs/promises";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "vite";

const outDir = "dist-demo";

export default defineConfig({
  // Relative, so it works from any folder (GitHub Pages serves /NEXUS/).
  base: "./",
  plugins: [
    react(),
    tailwindcss(),
    { name: "demo-index", apply: "build", closeBundle: () => rename(`${outDir}/demo.html`, `${outDir}/index.html`) },
  ],
  server: { port: 1430, strictPort: true, open: false, watch: { ignored: ["**/src-tauri/**"] } },
  preview: { port: 1431, strictPort: true },
  build: { target: "es2022", outDir, emptyOutDir: true, chunkSizeWarningLimit: 1500, rollupOptions: { input: "demo.html" } },
});
