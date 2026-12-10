import { reactRouter } from "@react-router/dev/vite";
import tailwindcss from "@tailwindcss/vite";
import { fumadocsMdx } from "fumadocs-mdx/vite";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [fumadocsMdx(), tailwindcss(), reactRouter()],
  resolve: { tsconfigPaths: true },
  // Pre-bundle lazily imported deps so the dev server never re-optimizes mid-session.
  optimizeDeps: { include: ["mermaid", "next-themes"] },
});
