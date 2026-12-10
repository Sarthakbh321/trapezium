import { glob } from "node:fs/promises";
import type { Config } from "@react-router/dev/config";
import { getSlugs } from "fumadocs-core/source";

/**
 * Fully static output (no server): every route — pages, search index, llms.txt,
 * sitemap — is prerendered to HTML/files at build time. Good for SEO and for
 * hosting anywhere (Cloudflare Pages, GitHub Pages, S3, …).
 */
export default {
  ssr: false,
  async prerender({ getStaticPaths }) {
    const paths = [...getStaticPaths()];
    for await (const entry of glob("**/*.mdx", { cwd: "content/docs" })) {
      const slugs = getSlugs(entry);
      paths.push(`/docs/${slugs.join("/")}`.replace(/\/$/, ""));
      paths.push(`/llms.mdx/docs/${[...slugs, "content.md"].join("/")}`);
    }
    return paths;
  },
} satisfies Config;
