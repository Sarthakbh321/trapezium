import { Files, Packages, Shell } from "./floors";
import { CableHolder, Leaner } from "./people";
import { Cloud, Roof } from "./scenery";

/**
 * The logo as a building in cutaway. Three floors of agents at work; the people are outside, and
 * so is the network cable.
 */
export function Building() {
  return (
    <svg
      className="building"
      viewBox="-40 -42 1100 645"
      role="img"
      aria-label="A three-storey building shaped like the Trapezium logo. Inside, small robots file papers, type at a terminal and unpack packages. Outside, one person holds an unplugged network cable and another sits against the wall with a laptop."
    >
      <Cloud x={84} y={62} className="drift" />
      <Cloud x={846} y={150} className="drift drift-late" />
      <path className="ground" d="M-40 601.5H1060" />
      <Roof />
      <Files />
      <Shell />
      <Packages />
      {/* the socket the cable would go in */}
      <g className="socket">
        <path className="outlined agent-fill" d="M196 470L218 466L212 496L190 500Z" />
        <path className="feature" d="M201 478V488M208 477V487" />
      </g>
      <CableHolder />
      <Leaner />
    </svg>
  );
}
