import type { ReactNode } from "react";
import { Agent } from "./agent";
import { Limb } from "./limb";
import { trapezium } from "./trapezium";

/** A small scene for one protection. The ground is at y = 190. */
function Scene({ children }: { children: ReactNode }) {
  return (
    <svg className="building scene" viewBox="0 14 320 200" aria-hidden="true">
      <path className="scene-ground" d="M14 190H306" />
      {children}
    </svg>
  );
}

/** Your app on one side, the agent in a box of its own on the other. */
export function SeparateProcess() {
  return (
    <Scene>
      <rect className="outlined paper" x="30" y="78" width="112" height="112" rx="5" />
      <path className="outlined-thin" d="M30 100H142M46 120H98M46 138H122M46 156H84" />
      <circle className="solid" cx="43" cy="89" r="3" />
      <circle className="solid" cx="54" cy="89" r="3" />
      <path className="outlined scene-box" d={trapezium(228, 190, 136, 152, 0.17)} />
      <Agent x={228} y={188} look={-4}>
        <Limb d="M-12 -50Q-24 -42 -19 -30" w={6} fill="var(--agent)" line={1.6} />
        <Limb d="M12 -50Q24 -42 19 -30" w={6} fill="var(--agent)" line={1.6} />
      </Agent>
    </Scene>
  );
}

/** The agent asks for two things and gets one. */
export function CheckedRequests() {
  return (
    <Scene>
      <Agent x={58} y={190} look={5}>
        <Limb d="M10 -52Q24 -58 34 -70" w={6} fill="var(--agent)" line={1.6} />
        <Limb d="M-12 -50Q-24 -42 -19 -30" w={6} fill="var(--agent)" line={1.6} />
      </Agent>
      <rect className="outlined paper" x="114" y="48" width="180" height="50" rx="5" />
      <text className="scene-text" x="130" y="78">
        sales.csv
      </text>
      <circle className="outlined scene-yes" cx="268" cy="73" r="13" />
      <path className="scene-tick" d="M262 73L267 78L275 68" />
      <rect className="outlined paper" x="114" y="112" width="180" height="50" rx="5" />
      <text className="scene-text" x="130" y="142">
        ~/.aws
      </text>
      <circle className="outlined paper" cx="268" cy="137" r="13" />
      <path className="feature" d="M263 132L273 142M273 132L263 142" />
    </Scene>
  );
}

/** The agent's box, padlocked from outside. */
export function LockedProcess() {
  return (
    <Scene>
      <path className="outlined scene-box-deep" d={trapezium(152, 190, 196, 158, 0.17)} />
      <Agent x={130} y={188} look={5}>
        <Limb d="M-12 -50Q-24 -42 -19 -30" w={6} fill="var(--agent)" line={1.6} />
        <Limb d="M12 -50Q24 -42 19 -30" w={6} fill="var(--agent)" line={1.6} />
      </Agent>
      <path className="scene-shackle-line" d="M196 132V112A22 22 0 0 1 240 112V132" />
      <path className="scene-shackle" d="M196 132V112A22 22 0 0 1 240 112V132" />
      <rect className="outlined folder" x="180" y="128" width="76" height="62" rx="7" />
      <circle className="solid" cx="218" cy="154" r="6.5" />
      <path className="feature" d="M218 156V169" />
    </Scene>
  );
}
