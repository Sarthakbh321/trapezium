import { Agent } from "../agent";
import { Limb } from "../limb";

const slope = 0.27;
const half = (y: number) => 172 + slope * (y - 56);
const CENTRE = 480;

/** One floor of the building: a slice of the logo's trapezium. */
function floorPath(top: number, bottom: number) {
  const [t, b] = [half(top), half(bottom)];
  return `M${CENTRE - t} ${top}H${CENTRE + t}L${CENTRE + b} ${bottom}H${CENTRE - b}Z`;
}

function Parcel({
  x,
  y,
  w,
  label,
  className,
}: {
  x: number;
  y: number;
  w: number;
  label: string;
  className?: string;
}) {
  return (
    <g className={className}>
      <rect className="outlined parcel" x={x} y={y} width={w} height="38" rx="2" />
      <path className="outlined-thin" d={`M${x} ${y + 10}H${x + w}`} />
      <text className="parcel-label" x={x + w / 2} y={y + 28} textAnchor="middle">
        {label}
      </text>
    </g>
  );
}

/** Top floor: an agent files papers. */
export function Files() {
  return (
    <g className="floor floor-files">
      <path className="floor-top" d={floorPath(56, 226)} />
      {/* shelves */}
      <path className="outlined-thin" d="M336 112H420M328 160H420" />
      {[340, 352, 366, 380, 394].map((x, i) => (
        <rect
          key={x}
          className={`outlined-thin ${i % 2 ? "paper" : "folder"}`}
          x={x}
          y={i % 2 ? 84 : 78}
          width="11"
          height={i % 2 ? 28 : 34}
        />
      ))}
      {[334, 346, 362, 392, 405].map((x, i) => (
        <rect
          key={x}
          className={`outlined-thin ${i % 2 ? "folder" : "paper"}`}
          x={x}
          y={i % 3 ? 128 : 134}
          width="11"
          height={i % 3 ? 32 : 26}
        />
      ))}
      {/* cabinet */}
      <rect className="outlined agent-fill" x="566" y="122" width="76" height="104" />
      <path className="outlined-thin" d="M566 157H642M566 192H642M594 175H614M594 210H614" />
      <g className="drawer">
        <path className="outlined folder" d="M554 124H630V157H554Z" />
        <path className="outlined-thin" d="M582 141H602" />
      </g>
      <g className="flying-paper">
        <path className="outlined-thin paper" d="M-12 -16H8L14 -10V16H-12Z" />
        <path className="outlined-thin" d="M-6 -4H7M-6 3H7M-6 10H2" />
      </g>
      <Agent x={484} y={226} look={4}>
        <g className="arm-throw">
          <Limb d="M8 -52Q22 -56 36 -70" w={6} fill="var(--agent)" line={1.6} />
        </g>
        <Limb d="M-12 -50Q-24 -44 -20 -32" w={6} fill="var(--agent)" line={1.6} />
      </Agent>
    </g>
  );
}

/** Middle floor: an agent types at a terminal. */
export function Shell() {
  return (
    <g className="floor floor-shell">
      <path className="floor-middle" d={floorPath(242, 412)} />
      {/* wall screen */}
      <rect className="outlined screen" x="316" y="266" width="152" height="92" rx="4" />
      <path className="outlined-thin" d="M316 282H468" />
      <text className="screen-text" x="326" y="302">
        $ ls
      </text>
      <text className="screen-text screen-dim" x="326" y="318">
        data.csv
      </text>
      <text className="screen-text type-line" x="326" y="336">
        $ python sum.py
      </text>
      <rect className="cursor" x="326" y="343" width="7" height="9" />
      {/* desk */}
      <path className="outlined folder" d="M536 356H694V366H536Z" />
      <path className="outlined-thin" d="M550 366V412M680 366V412" />
      <path className="outlined agent-fill" d="M606 310H668L674 350H612Z" />
      <path className="outlined-thin" d="M640 350V356M622 356H660" />
      <path className="prompt" d="M623 322L632 329L625 336M638 338H650" />
      {/* stool */}
      <path className="outlined paper" d="M498 382H542V390H498Z" />
      <path className="outlined-thin" d="M508 390L502 412M532 390L538 412" />
      <Agent x={520} y={412} seated look={5}>
        <g className="arm-type arm-type-a">
          <Limb d="M8 -50Q26 -44 46 -60" w={6} fill="var(--agent)" line={1.6} />
        </g>
        <g className="arm-type arm-type-b">
          <Limb d="M4 -44Q24 -36 52 -60" w={6} fill="var(--agent)" line={1.6} />
        </g>
      </Agent>
    </g>
  );
}

/** Ground floor: an agent unpacks packages. */
export function Packages() {
  return (
    <g className="floor floor-packages">
      <path className="floor-bottom" d={floorPath(428, 600)} />
      <Parcel x={258} y={562} w={84} label="numpy" />
      <Parcel x={346} y={562} w={66} label="zod" />
      <Parcel x={282} y={524} w={88} label="pandas" className="parcel-drop" />
      <Agent x={468} y={600} flip look={4}>
        <Limb d="M8 -52Q26 -64 40 -74" w={6} fill="var(--agent)" line={1.6} />
        <Limb d="M-10 -50Q-22 -42 -16 -32" w={6} fill="var(--agent)" line={1.6} />
      </Agent>
      {/* workbench: python and js side by side */}
      <path className="outlined folder" d="M560 544H742V554H560Z" />
      <path className="outlined-thin bench" d="M576 554V600M726 554V600" />
      <g className="chart">
        <rect className="outlined paper" x="640" y="476" width="86" height="60" rx="3" />
        <path className="bar bar-a" d="M654 528V506" />
        <path className="bar bar-b" d="M672 528V496" />
        <path className="bar bar-c" d="M690 528V512" />
        <path className="bar bar-d" d="M708 528V488" />
        <path className="outlined-thin bench" d="M683 536V544" />
      </g>
      <Agent x={590} y={600} look={5}>
        <g className="arm-type arm-type-b">
          <Limb d="M8 -50Q28 -48 46 -66" w={6} fill="var(--agent)" line={1.6} />
        </g>
      </Agent>
    </g>
  );
}
