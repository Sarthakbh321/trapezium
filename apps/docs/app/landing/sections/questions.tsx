import { useId, useState } from "react";
import { SectionHeading } from "../components/section-heading";
import { REPO } from "../constants";
import { FAQ } from "../faq";

function Question({ question, answer }: (typeof FAQ)[number]) {
  const [open, setOpen] = useState(false);
  const id = useId();
  return (
    <div className="question">
      <h3>
        <button
          type="button"
          aria-expanded={open}
          aria-controls={id}
          onClick={() => setOpen(!open)}
        >
          {question}
        </button>
      </h3>
      <div className="answer" id={id}>
        <p>{answer}</p>
      </div>
    </div>
  );
}

export function Questions() {
  return (
    <section className="section wrap" id="questions">
      <div className="questions">
        <SectionHeading title="Common questions">
          Something missing? <a href={`${REPO}/issues`}>Ask on GitHub</a>.
        </SectionHeading>
        <div>
          {FAQ.map((item) => (
            <Question key={item.question} {...item} />
          ))}
        </div>
      </div>
    </section>
  );
}
