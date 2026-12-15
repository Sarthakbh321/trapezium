import { SectionHeading } from "../components/section-heading";

/**
 * Packages and commands come from the workloads marked `supported` in `tests/workloads`, and the
 * limits from the ones marked `gap` or `unsupported`.
 */
const TASKS = [
  {
    name: "Work with files in a shell",
    body: "Search, filter and transform files with the commands models already know.",
    packages: "grep, sed, awk, jq, find, curl",
  },
  {
    name: "Write and test code",
    body: "Edit a project, run its tests or type checks, and fix what fails.",
    packages: "python, pytest, npm, tsc, make, patch",
  },
  {
    name: "Create documents",
    body: "Generate PDFs, Word files, spreadsheets and slide decks your users can download.",
    packages: "python-docx, python-pptx, openpyxl, reportlab, exceljs, jspdf",
  },
  {
    name: "Process uploads",
    body: "Extract text from PDFs, read spreadsheets, resize images and unpack zip files.",
    packages: "pillow, pypdf, openpyxl, jszip, js-yaml",
  },
  {
    name: "Call APIs and read web pages",
    body: "Fetch data from the hosts you allow and pull out what matters.",
    packages: "requests, beautifulsoup4, cheerio",
  },
  {
    name: "Analyse data",
    body: "Load a CSV, query it with SQL, fit a model and chart the result.",
    packages: "pandas, numpy, scikit-learn, matplotlib, duckdb, plotly",
  },
];

export function Uses() {
  return (
    <section className="tinted">
      <div className="section wrap">
        <SectionHeading title="What your agent can do with it">
          These tasks work today with the packages listed.
        </SectionHeading>
        <ul className="uses">
          {TASKS.map((task) => (
            <li key={task.name}>
              <h3>{task.name}</h3>
              <p>{task.body}</p>
              <p className="packages">{task.packages}</p>
            </li>
          ))}
        </ul>
        <div className="limits">
          <h3>Not supported yet</h3>
          <p>
            git, vitest, TypeScript 7, reading Parquet files with polars, and saving a sandbox to
            restore later.
          </p>
        </div>
      </div>
    </section>
  );
}
