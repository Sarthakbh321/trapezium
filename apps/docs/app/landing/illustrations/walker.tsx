import { Limb } from "./limb";
import { trapezium } from "./trapezium";

/** Walking off with the whole sandbox under one arm. */
export function Walker() {
  return (
    <svg className="building walker" viewBox="60 0 320 372" aria-hidden="true">
      <g className="stroll">
        {/* far arm and leg */}
        <Limb d="M192 132Q160 160 146 204" w={18} fill="var(--shirt)" />
        <Limb d="M143 206L141 212" w={13} fill="var(--skin-c)" />
        <Limb d="M204 222Q186 276 128 326" w={32} fill="var(--trousers)" />
        <path
          className="outlined shoe"
          d="M112 318L136 338L126 356Q120 362 114 354L92 330Q94 318 112 318Z"
        />
        {/* near leg */}
        <Limb d="M212 222Q248 280 250 342" w={33} fill="var(--trousers)" />
        <path className="outlined shoe" d="M232 340H268Q296 344 298 366H236Q230 366 230 358Z" />
        {/* jumper */}
        <path
          className="outlined shirt"
          d="M184 118Q210 100 238 116Q246 170 236 236Q210 246 184 236Q176 170 184 118Z"
        />
        {/* head */}
        <path className="outlined hair" d="M204 20Q168 20 166 62Q164 96 132 108Q170 128 204 100Z" />
        <path className="outlined skin-c" d="M200 82V112Q212 124 226 110V84Z" />
        <path
          className="outlined skin-c"
          d="M190 52Q190 22 218 22Q244 22 244 54L251 68L243 72Q242 94 220 94Q192 92 190 52Z"
        />
        <path
          className="outlined hair"
          d="M245 50Q230 46 222 34Q214 56 200 62Q198 72 188 72Q180 12 220 10Q250 12 245 50Z"
        />
        <g className="blink">
          <path className="feature" d="M233 55V61" />
        </g>
        <path className="feature" d="M226 78Q233 83 239 77" />
        {/* the sandbox */}
        <g className="carried">
          <path className="outlined carried-a" d={trapezium(272, 156, 70, 24, 0.27)} />
          <path className="outlined carried-b" d={trapezium(272, 184, 84, 24, 0.27)} />
          <path className="outlined carried-c" d={trapezium(272, 212, 98, 24, 0.27)} />
        </g>
        {/* near arm, round it */}
        <Limb d="M200 136Q182 206 228 220Q250 226 268 222" w={19} fill="var(--shirt)" />
        <Limb d="M270 222L284 219" w={13} fill="var(--skin-c)" />
      </g>
    </svg>
  );
}
