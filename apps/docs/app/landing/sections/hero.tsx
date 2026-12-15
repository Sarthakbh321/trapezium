import { Actions } from "../components/actions";
import { Tiles } from "../components/tiles";
import { Building } from "../illustrations/building/building";

export function Hero() {
  return (
    <section className="hero">
      <Tiles />
      <div className="hero-copy wrap">
        <h1>
          Give your agent a sandboxed <br />
          shell and filesystem.
        </h1>
        <p>
          A library for Python and Node, with pip and npm packages. No Docker, VM or hosted service
          needed.
        </p>
        <Actions />
      </div>
      <div className="hero-art">
        <Building />
      </div>
    </section>
  );
}
