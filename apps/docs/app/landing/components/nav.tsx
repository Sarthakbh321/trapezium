import { Link } from "react-router";
import { REPO } from "../constants";
import { Logo } from "./logo";
import { ThemeToggle } from "./theme-toggle";

export function Nav() {
  return (
    <header className="nav">
      <Link to="/" aria-label="Trapezium home">
        <Logo />
      </Link>
      <nav aria-label="Main">
        <Link to="/docs">Docs</Link>
        <a href="#security">Security</a>
        <a href={REPO}>GitHub</a>
      </nav>
      <ThemeToggle />
    </header>
  );
}
