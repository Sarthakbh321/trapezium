import { defineDocsSite } from "@trapezium/docs-kit";

export const site = defineDocsSite({
  name: "trapezium",
  url: import.meta.env.VITE_SITE_URL ?? "http://localhost:4321",
  docsRoute: "/docs",
  docsContentRoute: "/llms.mdx/docs",
  indexable: true,
  contentPath: "apps/docs/content/docs",
});
