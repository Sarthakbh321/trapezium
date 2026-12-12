"use client";
import { useTheme } from "next-themes";
import { Component, type ReactNode, use, useId, useSyncExternalStore } from "react";

// Mermaid works out shades from these, so they must be plain colours, not CSS variables.
const LIGHT = {
  darkMode: false,
  background: "#fafafa",
  primaryColor: "#ffffff",
  primaryTextColor: "#1a191d",
  primaryBorderColor: "#b9b7c0",
  lineColor: "#76747d",
  secondaryColor: "#f4f4f5",
  tertiaryColor: "#ffffff",
  clusterBkg: "#f4f4f5",
  clusterBorder: "#dcdbe0",
  edgeLabelBackground: "#fafafa",
  dropShadow: "none",
  useGradient: false,
};
const DARK = {
  darkMode: true,
  background: "#18171a",
  primaryColor: "#27262b",
  primaryTextColor: "#ededf0",
  primaryBorderColor: "#55535c",
  lineColor: "#8b8992",
  secondaryColor: "#222125",
  tertiaryColor: "#1d1c20",
  clusterBkg: "#1d1c20",
  clusterBorder: "#38363d",
  edgeLabelBackground: "#18171a",
  dropShadow: "none",
  useGradient: false,
};

/** Renders a Mermaid diagram client-side, following the docs light/dark theme. */
export function Mermaid({ chart }: { chart: string }) {
  const isClient = useSyncExternalStore(
    () => () => {},
    () => true,
    () => false,
  );
  if (!isClient) return null;
  return (
    <DiagramErrorBoundary chart={chart}>
      <MermaidContent chart={chart} />
    </DiagramErrorBoundary>
  );
}

/** A broken or unloadable diagram shows its source instead of taking down the page. */
class DiagramErrorBoundary extends Component<{ chart: string; children: ReactNode }> {
  override state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  override render() {
    if (!this.state.failed) return this.props.children;
    return (
      <pre className="my-6 overflow-x-auto rounded-xl border p-4 text-sm">
        <code>{this.props.chart}</code>
      </pre>
    );
  }
}

const cache = new Map<string, Promise<unknown>>();
function cached<T>(key: string, create: () => Promise<T>): Promise<T> {
  let promise = cache.get(key) as Promise<T> | undefined;
  if (!promise) {
    promise = create();
    cache.set(key, promise);
  }
  return promise;
}

function MermaidContent({ chart }: { chart: string }) {
  const id = useId();
  const { resolvedTheme } = useTheme();
  const { default: mermaid } = use(cached("mermaid", () => import("mermaid")));

  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "loose",
    fontFamily: "inherit",
    theme: "base",
    themeVariables: resolvedTheme === "dark" ? DARK : LIGHT,
  });

  const { svg, bindFunctions } = use(
    cached(`${chart}-${resolvedTheme}`, () =>
      mermaid.render(id.replaceAll(":", ""), chart.replaceAll("\\n", "\n")),
    ),
  );

  return (
    <div
      className="my-6 flex justify-center overflow-x-auto rounded-xl border bg-fd-card p-4"
      ref={(container) => {
        if (container) bindFunctions?.(container);
      }}
      // biome-ignore lint/security/noDangerouslySetInnerHtml: mermaid returns trusted SVG from our own docs.
      dangerouslySetInnerHTML={{ __html: svg }}
    />
  );
}
