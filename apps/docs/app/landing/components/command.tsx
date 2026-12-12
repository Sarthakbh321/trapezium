import { useCopy } from "../hooks/use-copy";

/** A command with a button that copies it. */
export function Command({ children }: { children: string }) {
  const { copied, copy } = useCopy(children);
  return (
    <div className="command">
      <code>
        <span className="dim">$</span> {children}
      </code>
      <button type="button" onClick={copy}>
        <svg viewBox="0 0 20 20" aria-hidden="true">
          {copied ? <path d="M4 10.5L8.5 15L16 6" /> : <path d="M7 7H16.5V17H7ZM13 7V3H3.5V13H7" />}
        </svg>
        <span aria-live="polite">{copied ? "Copied" : "Copy"}</span>
      </button>
    </div>
  );
}
