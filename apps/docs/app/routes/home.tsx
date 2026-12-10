import { HomeLayout } from "fumadocs-ui/layouts/home";
import { Link } from "react-router";
import { site } from "@/lib/site";

export const meta = () => [
  { title: "trapezium — an embeddable sandbox for AI agents" },
  {
    name: "description",
    content:
      "Give your agent a filesystem, a shell, and Python + JS/TS with real packages. Runs inside your app: no VM, no Docker flags, no paid service.",
  },
  { tagName: "link", rel: "canonical", href: site.url },
];

export default function Home() {
  return (
    <HomeLayout {...site.layout()}>
      <main className="flex flex-1 flex-col items-center justify-center gap-6 px-6 py-24 text-center">
        <span className="rounded-full border px-3 py-1 text-fd-muted-foreground text-xs">
          Pre-release
        </span>
        <h1 className="max-w-2xl text-balance font-semibold text-4xl tracking-tight sm:text-5xl">
          A secure sandbox for your agents. Just import it.
        </h1>
        <p className="max-w-xl text-balance text-fd-muted-foreground text-lg">
          Files, a shell, and Python and JavaScript/TypeScript with numpy, pandas and npm packages.
          A library you import, not infrastructure you run. Secure by default, configurable when you
          need it.
        </p>
        <div className="flex gap-3">
          <Link
            to="/docs"
            className="rounded-full bg-fd-primary px-5 py-2.5 font-medium text-fd-primary-foreground text-sm"
          >
            Read the docs
          </Link>
        </div>
      </main>
    </HomeLayout>
  );
}
