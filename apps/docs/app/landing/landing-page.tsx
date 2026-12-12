import { Footer } from "./components/footer";
import { Nav } from "./components/nav";
import { Attacks } from "./sections/attacks";
import { Closing } from "./sections/closing";
import { Compare } from "./sections/compare";
import { Hero } from "./sections/hero";
import { Isolation } from "./sections/isolation";
import { Questions } from "./sections/questions";
import { Setup } from "./sections/setup";
import { Uses } from "./sections/uses";
import "./styles/index.css";

export function LandingPage() {
  return (
    <div className="landing">
      <Nav />
      <main>
        <Hero />
        <Setup />
        <Compare />
        <Attacks />
        <Isolation />
        <Uses />
        <Questions />
        <Closing />
      </main>
      <Footer />
    </div>
  );
}
