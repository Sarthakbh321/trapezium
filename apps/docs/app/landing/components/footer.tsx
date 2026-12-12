import { Link } from "react-router";
import { REPO } from "../constants";
import { Logo } from "./logo";

export function Footer() {
  return (
    <footer className="footer wrap">
      <Logo />
      <nav aria-label="Footer">
        <Link to="/docs">Docs</Link>
        <a href={REPO}>GitHub</a>
        <a href={`${REPO}/blob/main/SECURITY.md`}>Report a vulnerability</a>
        <a href={`${REPO}/blob/main/LICENSE`}>Apache 2.0</a>
      </nav>
    </footer>
  );
}
