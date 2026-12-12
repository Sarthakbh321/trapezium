/** An outlined limb: one thick stroke in ink with a thinner one in the fill colour on top. */
export function Limb({
  d,
  w,
  fill,
  line = 2,
}: {
  d: string;
  w: number;
  fill: string;
  line?: number;
}) {
  return (
    <g fill="none" strokeLinecap="round" strokeLinejoin="round">
      <path d={d} stroke="var(--line)" strokeWidth={w + line * 2} />
      <path d={d} stroke={fill} strokeWidth={w} />
    </g>
  );
}
