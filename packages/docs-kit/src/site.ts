import type { BaseLayoutProps } from "fumadocs-ui/layouts/shared";
import { createElement } from "react";

export interface DocsSite {
  /** Shown in the nav and in page titles. */
  name: string;
  /** Canonical origin, e.g. https://example.com. Used for sitemap and canonical URLs. */
  url: string;
  /** Where docs pages live, e.g. "/docs". */
  docsRoute: string;
  /** Where per-page markdown (for LLMs/agents) is served. */
  docsContentRoute: string;
  /** Public sites are indexed; internal ones are `noindex` and disallow crawlers. */
  indexable: boolean;
  /** Repo path of the content dir, for "edit on GitHub" links. */
  contentPath: string;
  /** The picture in link previews, under `public/`. */
  image?: { path: string; width: number; height: number; alt: string };
  layout: () => BaseLayoutProps;
}

/** trapezium's mark: three layers on a tile. The same drawing as `assets/favicon.svg`. */
const Logo = () =>
  createElement(
    "svg",
    { viewBox: "0 0 32 32", width: 20, height: 20, "aria-hidden": true },
    createElement("rect", { width: 32, height: 32, rx: 7, fill: "#24104F" }),
    createElement("path", { d: "M10 8H22L23 12H9Z", fill: "#F2EDFF" }),
    createElement("path", { d: "M8.5 14H23.5L24.5 18H7.5Z", fill: "#B79BFA" }),
    createElement("path", { d: "M7 20H25L26 24H6Z", fill: "#7F52EA" }),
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
          // The wordmark is lowercase, like the logo; the name in prose and titles is not.
          createElement("span", { className: "lowercase" }, site.name),
        ),
      },
      ...(site.links ? { links: site.links } : {}),
    }),
  };
}
