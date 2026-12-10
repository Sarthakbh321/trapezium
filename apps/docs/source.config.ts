// Build-time only: MDX compiler options. Never import this from app code (it pulls in Node APIs).
import { remarkMdxMermaid } from "fumadocs-core/mdx-plugins";
import { defineConfig } from "fumadocs-mdx/config";

export default defineConfig({
  // ```mermaid fences become <Mermaid /> diagrams.
  mdxOptions: { remarkPlugins: [remarkMdxMermaid] },
});
