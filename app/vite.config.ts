import react from "@vitejs/plugin-react"
import { defineConfig } from "vite"

// HX_SERVER=http://127.0.0.1:PORT bun run dev sends API calls and sign-in to a running hx-server.
const target = process.env.HX_SERVER

export default defineConfig({
  base: "/app/",
  plugins: [react()],
  build: {
    outDir: "dist",
    emptyOutDir: true,
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            { name: "react", test: /node_modules\/(react|react-dom|react-router|scheduler)\// },
            { name: "ui-sdk", test: /node_modules\/@ui-sdk\//, entriesAware: true },
          ],
        },
      },
    },
  },
  server: target
    ? {
        proxy: Object.fromEntries(
          ["/v1", "/login"].map((path) => [path, { target, changeOrigin: true, headers: { origin: target } }]),
        ),
      }
    : undefined,
})
