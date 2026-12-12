import { Actions } from "../components/actions";
import { Tiles } from "../components/tiles";
import { Building } from "../illustrations/building/building";

export function Hero() {
  return (
    <section className="hero">
      <Tiles />
      <div className="hero-copy wrap">
        <h1>
          Run your agent’s code <br />
          without extra infrastructure.
        </h1>
        <p>A sandbox library for Python and Node. No VMs, containers or hosted services.</p>
        <Actions />
      </div>
      <div className="hero-art">
        <Building />
      </div>
    </section>
  );
}
