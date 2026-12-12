import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react()],
  server: {
    port: 5174,
    proxy: {
      "/detect-api": {
        target: process.env.VITE_DETECT_PROXY ?? "http://127.0.0.1:3001",
        rewrite: path => path.replace(/^\/detect-api/, ""),
      },
    },
  },
});
