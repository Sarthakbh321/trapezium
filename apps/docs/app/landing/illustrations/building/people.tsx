import { Limb } from "../limb";

/** Standing outside, holding the network cable nobody plugged in. */
export function CableHolder() {
  return (
    <g className="person person-cable">
      <path
        className="cable-line"
        d="M-40 592C10 606 26 570 8 540C-14 500 4 470 70 452C118 438 149 424 149 366"
      />
      {/* back arm on the hip */}
      <Limb d="M44 330Q14 372 50 404" w={17} fill="var(--shirt)" />
      {/* legs */}
      <path
        className="outlined trousers"
        d="M45 396H99Q106 480 112 584H80L73 452L58 584H24Q34 480 45 396Z"
      />
      <path
        className="outlined shoe"
        d="M24 584H58V594Q58 600 52 600H8Q8 586 24 584ZM80 584H112Q132 586 132 600H86Q80 600 80 594Z"
      />
      {/* torso */}
      <path
        className="outlined shirt"
        d="M43 316Q72 302 98 314Q108 356 102 408H42Q34 360 43 316Z"
      />
      {/* neck and head */}
      <path className="outlined skin-a" d="M62 282V308Q72 320 84 308V286Z" />
      <path
        className="outlined skin-a"
        d="M50 252Q50 224 76 224Q101 224 101 254L107 268L100 272Q99 294 78 294Q50 292 50 252Z"
      />
      <path
        className="outlined hair"
        d="M102 244Q94 232 80 240Q78 262 66 268Q62 288 50 284Q30 262 40 236Q52 206 82 210Q104 214 102 244Z"
      />
      <circle className="outlined hair" cx="44" cy="208" r="17" />
      <g className="blink">
        <path className="feature" d="M90 254V260" />
      </g>
      <path className="feature" d="M84 278Q90 282 95 277M86 246Q90 243 95 245" />
      {/* front arm, plug in hand */}
      <g className="plug-arm">
        <Limb d="M92 332Q108 382 138 362" w={17} fill="var(--shirt)" />
        <path className="pins" d="M142 330V314M156 330V314" />
        <path className="outlined plug" d="M134 328H164V350Q164 362 149 362Q134 362 134 350Z" />
        <path
          className="outlined skin-a"
          d="M134 350Q150 340 164 346Q170 356 160 364Q146 372 136 366Z"
        />
      </g>
    </g>
  );
}

/** Sitting against the sloping wall with a laptop. */
export function Leaner() {
  return (
    <g className="person person-leaner">
      {/* far leg */}
      <Limb d="M836 578Q880 524 912 508Q930 540 944 586" w={27} fill="var(--trousers-b)" />
      <path className="outlined shoe" d="M928 580H958Q984 582 984 600H930Z" />
      {/* near leg */}
      <Limb d="M832 580Q862 530 886 518Q896 552 898 586" w={30} fill="var(--trousers-b)" />
      <path className="outlined shoe" d="M882 582H912Q938 584 938 600H884Z" />
      {/* torso */}
      <path
        className="outlined shirt-b"
        d="M782 462Q804 436 832 456Q856 506 858 562Q838 574 806 566Q798 508 782 462Z"
      />
      {/* laptop */}
      <g className="laptop">
        <path className="outlined laptop-back" d="M888 500L924 440H972L936 500Z" />
        <path className="outlined agent-fill" d="M852 500H940V508H852Z" />
      </g>
      {/* head */}
      <path className="outlined skin-b" d="M798 424V452Q810 464 824 450V426Z" />
      <path
        className="outlined skin-b"
        d="M788 396Q788 366 815 366Q841 366 841 396L848 410L841 414Q840 436 818 436Q790 434 788 396Z"
      />
      <path
        className="outlined hair-b"
        d="M842 392Q830 382 812 388Q810 400 802 404L800 416Q782 412 782 388Q782 352 816 352Q848 352 842 392Z"
      />
      <g className="blink blink-late">
        <path className="feature" d="M830 400V406" />
      </g>
      <path className="feature" d="M822 420Q830 426 837 420M826 392Q831 389 836 391" />
      <path className="outlined glasses" d="M822 397H840V410H824ZM822 402L804 400" />
      {/* arm */}
      <Limb d="M808 474Q806 530 836 528Q856 520 872 498" w={18} fill="var(--shirt-b)" />
      <g className="typing-hand">
        <Limb d="M874 496L884 495" w={12} fill="var(--skin-b)" />
      </g>
      {/* mug */}
      <path
        className="outlined paper"
        d="M1006 566H1034V600H1006ZM1034 573Q1048 573 1048 582T1034 591"
      />
      <path className="steam" d="M1014 554Q1008 546 1014 538T1014 522" />
      <path className="steam steam-late" d="M1026 554Q1020 546 1026 538T1026 522" />
    </g>
  );
}
