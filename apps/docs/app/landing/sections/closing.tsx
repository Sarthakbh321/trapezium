import { Actions } from "../components/actions";
import { Tiles } from "../components/tiles";
import { Walker } from "../illustrations/walker";

export function Closing() {
  return (
    <section className="closing">
      <Tiles />
      <div className="wrap closing-grid">
        <div>
          <h2>Give your agent a sandbox</h2>
          <p>Install Trapezium and run your first script.</p>
          <Actions />
        </div>
        <Walker />
      </div>
    </section>
  );
}
