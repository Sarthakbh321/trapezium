import { defineDocsSite } from "@trapezium-sandbox/docs-kit";

export const site = defineDocsSite({
  name: "Trapezium dev",
  url: import.meta.env.VITE_SITE_URL ?? "http://localhost:4322",
  docsRoute: "/docs",
  docsContentRoute: "/llms.mdx/docs",
  indexable: false,
  contentPath: "apps/docs-dev/content/docs",
});
