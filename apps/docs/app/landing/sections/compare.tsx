import { useState } from "react";
import { SectionHeading } from "../components/section-heading";

const OPTIONS = ["No sandbox", "Docker", "Hosted sandbox"];

const ROWS = [
  {
    name: "What you set up",
    others: ["Nothing", "Docker on every machine, and an image", "An account and an API key"],
    ours: "One package",
  },
  {
    name: "Protects your files and keys",
    others: ["No", "Yes", "Yes"],
    ours: "Yes",
  },
  {
    name: "Where your data goes",
    others: ["Stays with you", "Stays with you", "To the provider"],
    ours: "Stays with you",
  },
  {
    name: "Cost",
    others: ["Free", "Your own servers", "Usually pay per use"],
    ours: "Free and open source",
  },
  {
    name: "Inside your own container",
    others: ["Yes", "Needs extra privileges", "Yes, over the network"],
    ours: "Yes, with no special settings",
  },
  {
    name: "Isolation",
    others: ["None", "Container", "VM or container"],
    ours: "Locked-down process",
  },
  {
    name: "Runs any Linux program",
    others: ["Yes", "Yes", "Yes"],
    ours: "No",
  },
];

export function Compare() {
  // On a phone only one alternative fits beside ours.
  const [picked, setPicked] = useState(2);
  return (
    <section className="tinted">
      <div className="section wrap">
        <SectionHeading title="How it compares">
          Four ways to run the code your agent writes.
        </SectionHeading>
        <div className="compare-pick">
          {OPTIONS.map((option, i) => (
            <button
              type="button"
              key={option}
              aria-pressed={i === picked}
              onClick={() => setPicked(i)}
            >
              {option}
            </button>
          ))}
        </div>
        <table className="compare">
          <thead>
            <tr>
              <th aria-label="Comparison" />
              <td className="ours">Trapezium</td>
              {OPTIONS.map((option, i) => (
                <td key={option} data-picked={i === picked}>
                  {option}
                </td>
              ))}
            </tr>
          </thead>
          <tbody>
            {ROWS.map((row) => (
              <tr key={row.name}>
                <th scope="row">{row.name}</th>
                <td className="ours">{row.ours}</td>
                {row.others.map((value, i) => (
                  <td key={OPTIONS[i]} data-picked={i === picked}>
                    {value}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
        <p className="compare-note">
          Choose Docker or a hosted sandbox if your agent needs PyTorch, a GPU, a headless browser
          or a server, or if you run code from many customers on one machine.
        </p>
      </div>
    </section>
  );
}
