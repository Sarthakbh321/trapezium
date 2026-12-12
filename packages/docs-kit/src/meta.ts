import type { DocsSite } from "./site.ts";

/** A schema.org node, or any other JSON. */
export type Json = string | number | boolean | null | Json[] | { [key: string]: Json };

export interface PageMeta {
  /** The whole `<title>`. Search results cut it at about 60 characters. */
  title: string;
  /** One or two sentences. Search results cut it at about 155 characters. */
  description: string;
  path: string;
  type?: "website" | "article";
  /** schema.org nodes about this page. */
  graph?: Json[];
  /** The same page as Markdown, for agents. */
  markdown?: string;
}

/** The absolute URL of a path on the site. */
export const absolute = (site: Pick<DocsSite, "url">, path: string) => new URL(path, site.url).href;

/** Title, description, canonical URL, share card and structured data for one page. */
export function pageMeta(site: DocsSite, page: PageMeta) {
  const url = absolute(site, page.path);
  const { title, description } = page;
  return [
    { title },
    { name: "description", content: description },
    { tagName: "link", rel: "canonical", href: url },
    { property: "og:site_name", content: site.name },
    { property: "og:title", content: title },
    { property: "og:description", content: description },
    { property: "og:url", content: url },
    { property: "og:type", content: page.type ?? "website" },
    ...(site.image
      ? [
          { property: "og:image", content: absolute(site, site.image.path) },
          { property: "og:image:width", content: String(site.image.width) },
          { property: "og:image:height", content: String(site.image.height) },
          { property: "og:image:alt", content: site.image.alt },
          { name: "twitter:card", content: "summary_large_image" },
        ]
      : []),
    ...(page.markdown
      ? [{ tagName: "link", rel: "alternate", type: "text/markdown", href: page.markdown }]
      : []),
    ...(page.graph
      ? [{ "script:ld+json": { "@context": "https://schema.org", "@graph": page.graph } }]
      : []),
  ];
}

/** {@link pageMeta} for a docs page: an article, and its place in the site. */
export function docsMeta(
  site: DocsSite,
  page: { title: string; description: string; url: string; markdownUrl: string },
) {
  const url = absolute(site, page.url);
  const trail = [
    { name: site.name, url: absolute(site, "/") },
    { name: "Docs", url: absolute(site, site.docsRoute) },
    ...(page.url === site.docsRoute ? [] : [{ name: page.title, url }]),
  ];
  return pageMeta(site, {
    title: `${page.title} · ${site.name} docs`,
    description: page.description,
    path: page.url,
    type: "article",
    markdown: page.markdownUrl,
    graph: [
      {
        "@type": "TechArticle",
        "@id": `${url}#article`,
        headline: page.title,
        description: page.description,
        url,
        inLanguage: "en",
        isPartOf: { "@id": `${absolute(site, "/")}#website` },
        about: { "@id": `${absolute(site, "/")}#software` },
      },
      {
        "@type": "BreadcrumbList",
        itemListElement: trail.map((item, i) => ({
          "@type": "ListItem",
          position: i + 1,
          name: item.name,
          item: item.url,
        })),
      },
    ],
  });
}
