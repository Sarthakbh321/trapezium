import { SectionHeading } from "../components/section-heading";
import { REPO } from "../constants";
import { CheckedRequests, LockedProcess, SeparateProcess } from "../illustrations/isolation-scenes";

const LAYERS = [
  {
    name: "Runs in a separate process",
    body: "The code never runs inside your app. Its process starts without your environment variables.",
    scene: <SeparateProcess />,
  },
  {
    name: "Checks every request",
    body: "To read a file or call an API, the code has to ask. It gets only what your settings allow.",
    scene: <CheckedRequests />,
  },
  {
    name: "Locked by the operating system",
    body: "Even if an attacker takes over that process, the operating system blocks your files, network and programs.",
    scene: <LockedProcess />,
  },
];

export function Isolation() {
  return (
    <section className="section wrap">
      <SectionHeading title="How the isolation works">
        Three layers sit between the code your agent writes and your machine.
      </SectionHeading>
      <ul className="layers">
        {LAYERS.map((layer) => (
          <li key={layer.name}>
            {layer.scene}
            <h3>{layer.name}</h3>
            <p>{layer.body}</p>
          </li>
        ))}
      </ul>
      <p className="layers-more">
        Every change is tested against a suite of escape attempts.{" "}
        <a href={`${REPO}/tree/main/tests/escapes`}>Read the attacks we test</a>
      </p>
    </section>
  );
}
