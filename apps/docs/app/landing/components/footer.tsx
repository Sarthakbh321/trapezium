import { Link } from "react-router";
import { CREATOR, REPO } from "../constants";
import { Logo } from "./logo";

export function Footer() {
  return (
    <footer className="footer wrap">
      <div className="footer-brand">
        <Logo />
        <p>
          Created by <a href={CREATOR.url}>{CREATOR.name}</a>
        </p>
      </div>
      <nav aria-label="Footer">
        <Link to="/docs">Docs</Link>
        <a href={REPO}>GitHub</a>
        <a href={`${REPO}/blob/main/SECURITY.md`}>Report a vulnerability</a>
        <a href={`${REPO}/blob/main/LICENSE`}>Apache 2.0</a>
      </nav>
    </footer>
  );
}
