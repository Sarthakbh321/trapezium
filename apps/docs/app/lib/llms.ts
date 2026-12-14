import { CREATOR, PACKAGE, REPO } from "@/landing/constants";
import { FAQ } from "@/landing/faq";

/** What opens `llms.txt` and `llms-full.txt`: enough to answer most questions without a page. */
export const llmsIntroduction = `# Trapezium

> Trapezium is an open-source sandbox library for Python and Node. It runs code written by AI agents in a locked-down process on your own machine, with no VMs, containers or hosted services.

- Install: \`pip install ${PACKAGE}\` or \`npm install ${PACKAGE}\`
- Import: \`from trapezium import Sandbox\` in Python, \`import { Sandbox } from "${PACKAGE}"\` in Node
- Licence: Apache 2.0
- Source: ${REPO}
- Created by: ${CREATOR.name} (${CREATOR.url})

## Give an agent a shell tool (Python)

\`\`\`python
from trapezium import Sandbox

sb = Sandbox()

def bash(script: str) -> str:
    """Run a bash script in the sandbox."""
    result = sb.shell(script)
    return result.stdout + result.stderr
\`\`\`

## Questions and answers

${FAQ.map(({ question, answer }) => `### ${question}\n\n${answer}`).join("\n\n")}`;
