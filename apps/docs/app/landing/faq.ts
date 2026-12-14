/**
 * Common questions. Keep each answer to a sentence or two that makes sense on its own: it is also
 * used in the structured data and `llms.txt`.
 */
export const FAQ = [
  {
    question: "What is Trapezium?",
    answer:
      "Trapezium is an open-source library that runs AI-generated code in a sandbox on your own machine. It works from Python and Node.",
  },
  {
    question: "Do I need Docker or a virtual machine?",
    answer: "No. Trapezium is a package you import, and it needs no root access.",
  },
  {
    question: "How is it different from E2B, Modal or Daytona?",
    answer:
      "They usually run your agent’s code on their servers. Trapezium runs it on yours, for free, but can’t use GPUs or run every Linux program.",
  },
  {
    question: "Which packages work?",
    answer:
      "Most pure Python and JavaScript packages, plus numpy, pandas, scikit-learn and matplotlib. PyTorch and npm packages with native binaries don’t.",
  },
  {
    question: "Can the code use the internet?",
    answer: "Only the hosts you allow. Network access is off by default.",
  },
  {
    question: "Which operating systems are supported?",
    answer:
      "Linux, on x64 and arm64, and macOS 26 or later on Apple silicon. Windows and Intel Macs aren’t supported.",
  },
];
