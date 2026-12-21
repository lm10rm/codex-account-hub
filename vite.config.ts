import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  build: {
    rollupOptions: { input: ["index.html", "hud.html"] },
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
});
