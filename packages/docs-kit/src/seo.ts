import type { LoaderOutput } from "fumadocs-core/source";
import { llms } from "fumadocs-core/source";
import { absolute } from "./meta.ts";
import type { DocsSite } from "./site.ts";

// biome-ignore lint/suspicious/noExplicitAny: fumadocs' loader output is generic over its config.
type AnySource = LoaderOutput<any>;

/** `llms.txt`, `llms-full.txt` and per-page markdown — how agents read the docs. */
export function createLlmsHandlers(
  source: AnySource,
  site: DocsSite,
  /** What an agent should know before it reads any page, as Markdown. Goes first. */
  introduction = `# ${site.name}`,
) {
  const docsLlms = llms(source, {
    renderPage: async (page) =>
      `# ${page.data.title} (${page.url})\n\n${await page.data.getText("processed")}`,
  });
  const text = (body: string, type = "text/plain") =>
    new Response(body, { headers: { "Content-Type": `${type}; charset=utf-8` } });

  // Absolute links, to the Markdown version of each page: what reads this file reads Markdown.
  const links = () =>
    source
      .getPages()
      // The start page first; the rest in the source's order.
      .toSorted((a, b) => Math.min(a.slugs.length, 1) - Math.min(b.slugs.length, 1))
      .map((page) => {
        const path = [site.docsContentRoute, ...page.slugs, "content.md"].join("/");
        return `- [${page.data.title}](${absolute(site, path)}): ${page.data.description ?? ""}`;
      })
      .join("\n");

  return {
    index: async () => text(`${introduction}\n\n## Docs\n\n${links()}\n`),
    full: async () => text(`${introduction}\n\n${await docsLlms.full()}`),
    /** `slugs` is the page path followed by a trailing `content.md` segment. */
    page: async (slugs: string[]) => {
      const page = source.getPage(slugs.slice(0, -1));
      if (!page) return new Response("Not found", { status: 404 });
      return text(await docsLlms.page(page), "text/markdown");
    },
  };
}

/** `sitemap.xml` and `robots.txt` responses. Internal sites disallow all crawlers. */
export function createSitemap(site: DocsSite, source: AnySource) {
  return {
    sitemap: () => {
      const urls = ["/", ...source.getPages().map((page) => page.url)]
        .map((path) => `  <url><loc>${new URL(path, site.url).href}</loc></url>`)
        .join("\n");
      return new Response(
        `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${urls}\n</urlset>\n`,
        { headers: { "Content-Type": "application/xml" } },
      );
    },
    robots: () =>
      new Response(
        // Every crawler is welcome, AI search and training included: being known is the point.
        site.indexable
          ? `User-agent: *\nAllow: /\n\nSitemap: ${new URL("/sitemap.xml", site.url).href}\n`
          : "User-agent: *\nDisallow: /\n",
        { headers: { "Content-Type": "text/plain" } },
      ),
  };
}
