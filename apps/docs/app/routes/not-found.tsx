import { HomeLayout } from "fumadocs-ui/layouts/home";
import { DefaultNotFound } from "fumadocs-ui/layouts/home/not-found";
import { site } from "@/lib/site";

export const meta = () => [
  { title: `Not found · ${site.name}` },
  { name: "robots", content: "noindex" },
];

export default function NotFound() {
  return (
    <HomeLayout {...site.layout()}>
      <DefaultNotFound />
    </HomeLayout>
  );
}
