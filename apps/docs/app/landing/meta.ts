import { absolute, type Json, pageMeta } from "@trapezium-sandbox/docs-kit";
import { site } from "@/lib/site";
import { CREATOR, PACKAGE, REPO } from "./constants";
import { FAQ } from "./faq";

const DESCRIPTION =
  "Open-source library that gives AI agents a sandboxed shell and filesystem inside your Python or Node app, with pip and npm packages. No Docker, VM or hosted service needed.";

const home = absolute(site, "/");

/** What the page says about itself to search engines and assistants. Only facts the page shows. */
const graph: Json[] = [
  {
    "@type": "WebSite",
    "@id": `${home}#website`,
    name: site.name,
    url: home,
    description: DESCRIPTION,
    inLanguage: "en",
  },
  {
    "@type": ["SoftwareApplication", "SoftwareSourceCode"],
    "@id": `${home}#software`,
    name: site.name,
    alternateName: PACKAGE,
    description: DESCRIPTION,
    url: home,
    image: absolute(site, "/og.png"),
    applicationCategory: "DeveloperApplication",
    applicationSubCategory: "Code sandbox for AI agents",
    operatingSystem: "Linux, macOS",
    programmingLanguage: ["Python", "JavaScript", "TypeScript"],
    codeRepository: REPO,
    author: { "@type": "Person", name: CREATOR.name, url: CREATOR.url },
    license: "https://www.apache.org/licenses/LICENSE-2.0",
    isAccessibleForFree: true,
    offers: { "@type": "Offer", price: "0", priceCurrency: "USD" },
    softwareHelp: { "@type": "CreativeWork", url: absolute(site, site.docsRoute) },
    sameAs: [
      REPO,
      `https://pypi.org/project/${PACKAGE}/`,
      `https://www.npmjs.com/package/${PACKAGE}`,
    ],
  },
  {
    "@type": "FAQPage",
    "@id": `${home}#questions`,
    mainEntity: FAQ.map(({ question, answer }) => ({
      "@type": "Question",
      name: question,
      acceptedAnswer: { "@type": "Answer", text: answer },
    })),
  },
];

export const landingMeta = () =>
  pageMeta(site, {
    title: "Trapezium: a sandboxed shell and filesystem for AI agents in Python and Node",
    description: DESCRIPTION,
    path: "/",
    graph,
  });
