import type { ReactNode } from "react";

export function SectionHeading({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="heading">
      <h2>{title}</h2>
      <p>{children}</p>
    </div>
  );
}
