/** A trapezium standing on its wide side, centred on `x`, its base at `y`. */
export function trapezium(x: number, y: number, base: number, height: number, slope = 0.16) {
  const inset = height * slope;
  return `M${x - base / 2 + inset} ${y - height}H${x + base / 2 - inset}L${x + base / 2} ${y}H${x - base / 2}Z`;
}
