import type { ReactNode } from "react";
import { Limb } from "./limb";
import { trapezium } from "./trapezium";

/** An agent: a trapezium-headed worker. Drawn around (0, 0) at its feet, facing right. */
export function Agent({
  x,
  y,
  flip = false,
  seated = false,
  look = 0,
  children,
}: {
  x: number;
  y: number;
  flip?: boolean;
  seated?: boolean;
  /** Moves the eyes sideways: positive is towards the front. */
  look?: number;
  /** Arms, and what they hold. */
  children?: ReactNode;
}) {
  return (
    <g transform={`translate(${x} ${y}) scale(${flip ? -1 : 1} 1)`}>
      {seated ? (
        <>
          <Limb d="M-4 -30H18V-5" w={7} fill="var(--agent)" line={1.6} />
          <path className="solid" d="M14 -6H26Q30 -6 30 0H14Z" />
        </>
      ) : (
        <>
          <Limb d="M-8 -24V-5M8 -24V-5" w={7} fill="var(--agent)" line={1.6} />
          <path className="solid" d="M-13 -6H-1Q3 -6 3 0H-13ZM3 -6H15Q19 -6 19 0H3Z" />
        </>
      )}
      <g className="agent-body">
        <path className="outlined agent-fill" d={trapezium(0, -24, 38, 38, 0.12)} />
        <path className="agent-detail" d="M-8 -36H8" />
        <path className="outlined-thin" d="M0 -104V-95" />
        <circle className="agent-lamp" cx="0" cy="-107" r="4" />
        <path className="outlined agent-fill" d={trapezium(0, -60, 58, 36, 0.22)} />
        <g className="agent-eyes">
          <rect className="solid" x={-11 + look} y="-84" width="6" height="11" rx="3" />
          <rect className="solid" x={5 + look} y="-84" width="6" height="11" rx="3" />
        </g>
        {children}
      </g>
    </g>
  );
}
