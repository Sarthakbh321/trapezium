import type { BaseLayoutProps } from "fumadocs-ui/layouts/shared";
import { createElement } from "react";

export interface DocsSite {
  /** Shown in the nav and in page titles. */
  name: string;
  /** Canonical origin, e.g. https://docs.example.com — used for sitemap and canonical URLs. */
  url: string;
  /** Where docs pages live, e.g. "/docs". */
  docsRoute: string;
  /** Where per-page markdown (for LLMs/agents) is served. */
  docsContentRoute: string;
  /** Public sites are indexed; internal ones are `noindex` and disallow crawlers. */
  indexable: boolean;
  /** Repo path of the content dir, for "edit on GitHub" links. */
  contentPath: string;
  layout: () => BaseLayoutProps;
}

/** trapezium's mark: a trapezium on an ink tile (theme-aware). */
const Logo = () =>
  createElement(
    "svg",
    { viewBox: "0 0 32 32", width: 20, height: 20, "aria-hidden": true },
    createElement("rect", { width: 32, height: 32, rx: 7, fill: "var(--color-fd-foreground)" }),
    createElement("path", { d: "M11 9h10l5 14H6z", fill: "var(--color-fd-primary)" }),
  );

export function defineDocsSite(
  site: Omit<DocsSite, "layout"> & { links?: BaseLayoutProps["links"] },
): DocsSite {
  return {
    ...site,
    layout: () => ({
      nav: {
        title: createElement(
          "span",
          {
            className:
              "inline-flex items-center gap-2 font-bold [font-family:var(--trapezium-display)]",
          },
          createElement(Logo),
          site.name,
        ),
      },
      ...(site.links ? { links: site.links } : {}),
    }),
  };
}
