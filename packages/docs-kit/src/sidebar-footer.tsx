"use client";
import { useTheme } from "next-themes";
import type { ReactNode } from "react";

const ROW =
  "flex w-full cursor-pointer items-center gap-2 rounded-lg p-2 text-start text-fd-muted-foreground transition-colors hover:bg-fd-accent/50 hover:text-fd-accent-foreground/80";

function Icon({ children }: { children: ReactNode }) {
  return (
    <svg
      viewBox="0 0 24 24"
      className="size-4 shrink-0"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

/**
 * The bottom of the docs sidebar: labelled rows like the menu above them, in place of the
 * framework's icon bar. Both labels are in the page and CSS picks one, so the prerendered HTML is
 * right in either theme.
 */
export function SidebarFooter() {
  const { resolvedTheme, setTheme } = useTheme();
  return (
    <div className="flex flex-col md:border-t md:pt-2">
      <a
        className={ROW}
        href="https://github.com/trapezium-sandbox/trapezium"
        target="_blank"
        rel="noreferrer"
      >
        <svg viewBox="0 0 24 24" className="size-4 shrink-0" fill="currentColor" aria-hidden="true">
          <path d="M12 .3a12 12 0 0 0-3.8 23.4c.6.1.8-.3.8-.6v-2c-3.3.7-4-1.6-4-1.6-.6-1.4-1.4-1.8-1.4-1.8-1-.7.1-.7.1-.7 1.2 0 1.9 1.2 1.9 1.2 1 1.8 2.8 1.3 3.5 1 0-.8.4-1.3.7-1.6-2.7-.3-5.5-1.3-5.5-6 0-1.2.5-2.3 1.3-3.1-.2-.4-.6-1.6 0-3.2 0 0 1-.3 3.4 1.2a11.5 11.5 0 0 1 6 0c2.3-1.5 3.3-1.2 3.3-1.2.6 1.6.2 2.8 0 3.2.9.8 1.3 1.9 1.3 3.2 0 4.6-2.8 5.6-5.5 5.9.5.4.9 1 .9 2.2v3.3c0 .3.1.7.8.6A12 12 0 0 0 12 .3" />
        </svg>
        GitHub
      </a>
      <button
        type="button"
        className={ROW}
        onClick={() => setTheme(resolvedTheme === "dark" ? "light" : "dark")}
      >
        <span className="flex items-center gap-2 dark:hidden">
          <Icon>
            <path d="M20.5 13.5A8.5 8.5 0 1 1 10.5 3.5a6.6 6.6 0 0 0 10 10Z" />
          </Icon>
          Dark mode
        </span>
        <span className="hidden items-center gap-2 dark:flex">
          <Icon>
            <circle cx="12" cy="12" r="4" />
            <path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" />
          </Icon>
          Light mode
        </span>
      </button>
    </div>
  );
}
