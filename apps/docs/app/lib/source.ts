import { createLlmsHandlers, createSitemap } from "@trapezium-sandbox/docs-kit";
import { loader } from "fumadocs-core/source";
import { defineDocs } from "fumadocs-mdx/macro";
import { llmsIntroduction } from "./llms";
import { site } from "./site";

export const docs = defineDocs({
  dir: "content/docs",
  docs: {
    async: true,
    postprocess: { includeProcessedMarkdown: true },
  },
});

export const source = loader({ source: docs.toFumadocsSource(), baseUrl: site.docsRoute });
export const llmsHandlers = createLlmsHandlers(source, site, llmsIntroduction);
export const seo = createSitemap(site, source);
