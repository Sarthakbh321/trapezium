import { useTheme } from "next-themes";

/** A little window: day outside in the light theme, night in the dark one. */
export function ThemeToggle() {
  const { resolvedTheme, setTheme } = useTheme();
  return (
    <button
      type="button"
      className="theme-toggle"
      aria-label="Switch between light and dark"
      onClick={() => setTheme(resolvedTheme === "dark" ? "light" : "dark")}
    >
      <svg viewBox="0 0 56 30" aria-hidden="true">
        <rect className="sky" x="1.25" y="1.25" width="53.5" height="27.5" rx="13.75" />
        <path className="stars" d="M15 9V9.1M22 18V18.1M12 20V20.1" />
        <g className="orb">
          <circle className="sun" cx="15.5" cy="15" r="8.5" />
          <circle className="bite" cx="20" cy="11.5" r="7" />
        </g>
      </svg>
    </button>
  );
}
