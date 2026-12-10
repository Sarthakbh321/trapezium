import { HomeLayout } from "fumadocs-ui/layouts/home";
import { Link } from "react-router";
import { site } from "@/lib/site";

export const meta = () => [{ title: "trapezium developer docs" }];

const sections = [
  { href: "/docs", title: "Start here", body: "Requirements and where to read next." },
  {
    href: "/docs/architecture",
    title: "Architecture",
    body: "Core, worker, engine, security model, configuration.",
  },
  { href: "/docs/research/findings", title: "Research", body: "Verified facts behind the design." },
  {
    href: "/docs/testing",
    title: "Testing",
    body: "How every requirement is proven, deterministically.",
  },
  { href: "/docs/tooling", title: "Tooling", body: "Every tool in the repo and why it's there." },
  { href: "/docs/decisions", title: "Decisions", body: "ADRs: what we chose and what we didn't." },
];

export default function Home() {
  return (
    <HomeLayout {...site.layout()}>
      <main className="mx-auto flex w-full max-w-5xl flex-1 flex-col gap-10 px-6 py-20">
        <div className="flex flex-col gap-3">
          <h1 className="font-semibold text-4xl tracking-tight">Building trapezium</h1>
          <p className="max-w-2xl text-fd-muted-foreground text-lg">
            Everything engineers and coding agents need to understand, change and ship trapezium.
            Agents: start at{" "}
            <a className="underline" href="/llms.txt">
              /llms.txt
            </a>
            .
          </p>
        </div>
        <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
          {sections.map((s) => (
            <Link
              key={s.href}
              to={s.href}
              className="rounded-xl border bg-fd-card p-5 transition-colors hover:bg-fd-accent"
            >
              <h2 className="font-medium">{s.title}</h2>
              <p className="mt-1 text-fd-muted-foreground text-sm">{s.body}</p>
            </Link>
          ))}
        </div>
      </main>
    </HomeLayout>
  );
}
