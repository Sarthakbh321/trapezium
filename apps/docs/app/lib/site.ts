import { defineDocsSite } from "@trapezium-sandbox/docs-kit";

export const site = defineDocsSite({
  name: "Trapezium",
  url: import.meta.env.VITE_SITE_URL ?? "https://trapezium-sandbox.github.io",
  docsRoute: "/docs",
  docsContentRoute: "/llms.mdx/docs",
  indexable: true,
  image: {
    path: "/og.png",
    width: 1200,
    height: 630,
    alt: "Run your agent's code without extra infrastructure. Robots at work inside a trapezium-shaped building.",
  },
  contentPath: "apps/docs/content/docs",
});
