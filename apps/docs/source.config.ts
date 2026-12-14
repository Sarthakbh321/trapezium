// Build-time only: MDX compiler options. Never import this from app code (it pulls in Node APIs).
import { codeThemes } from "@trapezium-sandbox/docs-kit/code-themes";
import { rehypeCodeDefaultOptions, remarkMdxMermaid } from "fumadocs-core/mdx-plugins";
import { defineConfig } from "fumadocs-mdx/config";

export default defineConfig({
  // ```mermaid fences become <Mermaid /> diagrams.
  mdxOptions: {
    remarkPlugins: [remarkMdxMermaid],
    rehypeCodeOptions: { ...rehypeCodeDefaultOptions, themes: codeThemes },
  },
});
