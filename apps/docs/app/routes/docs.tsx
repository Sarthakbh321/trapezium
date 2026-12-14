import { docsMeta } from "@trapezium-sandbox/docs-kit";
import { getMDXComponents } from "@trapezium-sandbox/docs-kit/mdx";
import { SidebarFooter } from "@trapezium-sandbox/docs-kit/sidebar-footer";
import { useFumadocsLoader } from "fumadocs-core/source/client";
import { DocsLayout } from "fumadocs-ui/layouts/docs";
import {
  DocsBody,
  DocsDescription,
  DocsPage,
  DocsTitle,
  MarkdownCopyButton,
} from "fumadocs-ui/layouts/docs/page";
import { use } from "react";
import { site } from "@/lib/site";
import { docs, source } from "@/lib/source";
import type { Route } from "./+types/docs";

export async function loader({ params }: Route.LoaderArgs) {
  const slugs = params["*"].split("/").filter((s) => s.length > 0);
  const page = source.getPage(slugs);
  if (!page) throw new Response("Not found", { status: 404 });
  return {
    path: page.path,
    url: page.url,
    title: page.data.title,
    description: page.data.description ?? "",
    markdownUrl: `${site.docsContentRoute}/${[...page.slugs, "content.md"].join("/")}`,
    pageTree: await source.serializePageTree(source.getPageTree()),
  };
}

export function meta({ loaderData }: Route.MetaArgs) {
  if (!loaderData) return [{ title: site.name }];
  return docsMeta(site, loaderData);
}

function Content({ path, markdownUrl }: { path: string; markdownUrl: string }) {
  const page = docs.getPage(path);
  if (!page) throw new Error(`Unknown page: ${path}`);
  const { toc } = use(page.load());
  const Mdx = page.body;
  return (
    <DocsPage toc={toc}>
      <DocsTitle>{page.title}</DocsTitle>
      <DocsDescription>{page.description}</DocsDescription>
      <div className="-mt-4 flex flex-row items-center gap-2 border-b pb-6">
        <MarkdownCopyButton markdownUrl={markdownUrl} />
      </div>
      <DocsBody>
        <Mdx components={getMDXComponents()} />
      </DocsBody>
    </DocsPage>
  );
}

export default function Page({ loaderData }: Route.ComponentProps) {
  const { path, pageTree, markdownUrl } = useFumadocsLoader(loaderData);
  return (
    <DocsLayout
      {...site.layout()}
      tree={pageTree}
      themeSwitch={{ enabled: false }}
      sidebar={{ footer: <SidebarFooter /> }}
    >
      <Content path={path} markdownUrl={markdownUrl} />
    </DocsLayout>
  );
}
