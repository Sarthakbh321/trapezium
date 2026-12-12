import { Link } from "react-router";
import { REPO } from "../constants";

/** The page's two calls to action. */
export function Actions() {
  return (
    <div className="actions">
      <Link className="button" to="/docs">
        Get started
      </Link>
      <a className="button button-plain" href={REPO}>
        View on GitHub
      </a>
    </div>
  );
}
