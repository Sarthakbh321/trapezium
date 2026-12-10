import { defineDocsSite } from "@trapezium/docs-kit";

export const site = defineDocsSite({
  name: "trapezium dev",
  url: import.meta.env.VITE_SITE_URL ?? "http://localhost:4322",
  docsRoute: "/docs",
  docsContentRoute: "/llms.mdx/docs",
  indexable: false,
  contentPath: "apps/docs-dev/content/docs",
});
