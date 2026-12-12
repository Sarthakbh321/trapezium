import { type KeyboardEvent, useRef, useState } from "react";
import { SectionHeading } from "../components/section-heading";
import { Tiles } from "../components/tiles";
import { useSeen } from "../hooks/use-seen";

/**
 * Real attacks with the sandbox's real replies, recorded from `Sandbox`. Record them again when a
 * message changes.
 */
const ATTACKS = [
  {
    tab: "Files",
    title: "Your files aren’t visible",
    body: "Each sandbox has its own filesystem. You decide which files to copy in, and the rest of your disk isn’t there.",
    code: "cat ~/.aws/credentials",
    reply:
      "cat: /workspace/.aws/credentials: no such file or directory: /workspace/.aws/credentials",
  },
  {
    tab: "API keys",
    title: "Your environment variables aren’t shared",
    body: "Here the app has an OpenAI key set, and the sandbox sees an empty value. It only gets variables you pass in.",
    code: 'echo "key: [$OPENAI_API_KEY]"',
    reply: "key: []",
  },
  {
    tab: "Network",
    title: "Network access is off by default",
    body: "When your agent needs an API, allow that host by name. Private and cloud metadata addresses stay blocked.",
    code: "curl http://169.254.169.254/latest/meta-data/",
    reply:
      "curl: network error: access denied: network access is off (network.mode); refused 169.254.169.254:80 (network_denied)",
  },
  {
    tab: "Limits",
    title: "Runaway code gets stopped",
    body: "You set the time limit: 3 seconds here, 60 by default. Memory, output and storage have limits too.",
    prompt: ">>>",
    code: 'sb.run_js("while (true) {}")',
    reply:
      "SandboxError: the run took longer than 3s (limits.timeout_s) and was stopped; files are kept, interpreter state is lost",
  },
];

/** Tabs that move on by themselves. The progress line is the timer: when it ends, so does the turn. */
export function Attacks() {
  const [ref, seen] = useSeen<HTMLDivElement>();
  const [index, setIndex] = useState(0);
  const tabs = useRef<(HTMLButtonElement | null)[]>([]);

  const onKeyDown = (event: KeyboardEvent) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
    if (!step) return;
    const next = (index + step + ATTACKS.length) % ATTACKS.length;
    setIndex(next);
    tabs.current[next]?.focus();
  };

  return (
    <section className="attacks" id="security">
      <Tiles />
      <div className="wrap">
        <SectionHeading title="Your files, keys and network stay private">
          Code in the sandbox can only use what you give it. Here is what it gets when it tries to
          reach anything else.
        </SectionHeading>
        <div className="carousel" ref={ref} data-playing={seen}>
          <div
            className="tabs"
            role="tablist"
            aria-label="What the sandbox blocks"
            onKeyDown={onKeyDown}
          >
            {ATTACKS.map((attack, i) => (
              <button
                type="button"
                role="tab"
                key={attack.tab}
                id={`attack-tab-${i}`}
                aria-selected={i === index}
                aria-controls={`attack-${i}`}
                tabIndex={i === index ? 0 : -1}
                ref={(el) => {
                  tabs.current[i] = el;
                }}
                onClick={() => setIndex(i)}
              >
                {attack.tab}
                <span
                  className="progress"
                  onAnimationEnd={() => setIndex((index + 1) % ATTACKS.length)}
                />
              </button>
            ))}
          </div>
          <div className="stack">
            {ATTACKS.map((attack, i) => (
              <div
                className="attack"
                role="tabpanel"
                key={attack.tab}
                id={`attack-${i}`}
                aria-labelledby={`attack-tab-${i}`}
                data-on={i === index}
              >
                <div>
                  <h3>{attack.title}</h3>
                  <p>{attack.body}</p>
                </div>
                <pre>
                  <span className="dim">{attack.prompt ?? "$"}</span> {attack.code}
                  {"\n\n"}
                  <span className="out">{attack.reply}</span>
                </pre>
              </div>
            ))}
          </div>
        </div>
      </div>
    </section>
  );
}
