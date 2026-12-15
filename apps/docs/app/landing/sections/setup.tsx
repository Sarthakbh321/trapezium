import { type ReactNode, useState } from "react";
import { Command } from "../components/command";
import { SectionHeading } from "../components/section-heading";
import { PACKAGE } from "../constants";
import { useSeen } from "../hooks/use-seen";

const K = ({ children }: { children: ReactNode }) => <span className="kw">{children}</span>;
const S = ({ children }: { children: ReactNode }) => <span className="str">{children}</span>;

/** Both were run as written. */
const SAMPLES = [
  {
    name: "Python",
    install: `pip install ${PACKAGE}`,
    code: (
      <>
        <K>from</K> trapezium <K>import</K> Sandbox{"\n\n"}
        sb = Sandbox(){"\n\n"}
        <K>def</K> bash(script: str) -&gt; str:{"\n"}
        {"    "}
        <S>"""Run a bash script in the sandbox."""</S>
        {"\n"}
        {"    "}result = sb.shell(script){"\n"}
        {"    "}
        <K>return</K> result.stdout + result.stderr
      </>
    ),
  },
  {
    name: "TypeScript",
    install: `npm install ${PACKAGE}`,
    code: (
      <>
        <K>import</K> {"{ Sandbox }"} <K>from</K> <S>"{PACKAGE}"</S>;{"\n\n"}
        <K>const</K> sb = <K>await</K> Sandbox.create();{"\n\n"}
        <K>async function</K> bash(script: string) {"{"}
        {"\n"}
        {"  "}
        <K>const</K> result = <K>await</K> sb.shell(script);{"\n"}
        {"  "}
        <K>return</K> result.stdout + result.stderr;{"\n"}
        {"}"}
      </>
    ),
  },
];

/** An agent using that tool. The output is the sandbox's own. */
function Conversation() {
  const [ref, seen] = useSeen<HTMLOListElement>();
  return (
    <ol className="chat" ref={ref} data-seen={seen}>
      <li className="chat-user">Make a Word file of my open TODOs.</li>
      <li className="chat-tool">
        <b>bash</b>
        <pre>
          grep TODO notes.txt | cut -c7- &gt; todo.txt{"\n"}
          pip install python-docx{"\n"}
          python -c "{"\n"}
          import docx{"\n"}d = docx.Document(){"\n"}
          for t in open('todo.txt'):{"\n"}
          {"  "}d.add_paragraph(t.strip()){"\n"}
          d.save('todo.docx')"{"\n"}
          ls todo.docx
        </pre>
        <pre className="out">
          Successfully installed python-docx-1.2.0 lxml-6.1.3 typing-extensions-4.15.0{"\n"}
          todo.docx
        </pre>
      </li>
      <li className="chat-agent">Done: todo.docx lists your two open TODOs.</li>
    </ol>
  );
}

export function Setup() {
  const [language, setLanguage] = useState(0);
  return (
    <section className="section wrap">
      <SectionHeading title="Add it like any other package">
        Install it, then give your agent one function to call. It works with any framework that
        supports tools.
      </SectionHeading>
      <div className="setup">
        <div>
          <div className="code-tabs">
            {SAMPLES.map((sample, i) => (
              <button
                type="button"
                key={sample.name}
                aria-pressed={i === language}
                onClick={() => setLanguage(i)}
              >
                {sample.name}
              </button>
            ))}
          </div>
          {SAMPLES[language] && <Command key={language}>{SAMPLES[language].install}</Command>}
          <div className="stack code">
            {SAMPLES.map((sample, i) => (
              <pre key={sample.name} data-on={i === language}>
                {sample.code}
              </pre>
            ))}
          </div>
        </div>
        <Conversation />
      </div>
    </section>
  );
}
