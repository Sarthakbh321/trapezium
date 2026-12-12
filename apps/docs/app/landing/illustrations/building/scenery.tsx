/** On the roof: a cat. */
export function Roof() {
  return (
    <g className="roof">
      <g className="cat">
        <path className="tail" d="M584 50Q618 52 616 26T632 10" />
        <path
          className="solid"
          d="M540 56Q536 22 552 8L549 -14L561 -5H573L585 -14L583 8Q598 26 594 56Z"
        />
        <path className="cat-eyes" d="M559 4V6M573 4V6" />
      </g>
    </g>
  );
}

export function Cloud({ x, y, className }: { x: number; y: number; className: string }) {
  return (
    <g className={className}>
      <path
        className="outlined paper cloud"
        transform={`translate(${x} ${y})`}
        d="M0 40Q-18 40 -18 26T2 12Q6 -8 30 -6T58 10Q84 6 86 26T68 40Z"
      />
    </g>
  );
}
