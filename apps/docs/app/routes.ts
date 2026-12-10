import { index, type RouteConfig, route } from "@react-router/dev/routes";

export default [
  index("routes/home.tsx"),
  route("docs/*", "routes/docs.tsx"),
  route("api/search", "routes/search.ts"),
  // For agents and LLM tools:
  route("llms.txt", "routes/llms-index.ts"),
  route("llms-full.txt", "routes/llms-full.ts"),
  route("llms.mdx/docs/*", "routes/llms-page.ts"),
  // SEO:
  route("sitemap.xml", "routes/sitemap.ts"),
  route("robots.txt", "routes/robots.ts"),
  route("*", "routes/not-found.tsx"),
] satisfies RouteConfig;
