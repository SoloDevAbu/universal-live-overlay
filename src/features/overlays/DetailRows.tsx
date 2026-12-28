import { type ReactNode, useId } from "react";

/** A named group of settings in the details of one overlay. */
export function DetailRows({ title, children }: { title: string; children: ReactNode }) {
  const id = useId();
  return (
    <section aria-labelledby={id} className="mt-5">
      <h2 id={id} className="mb-2 font-semibold text-sm">
        {title}
      </h2>
      <ul className="divide-y divide-border rounded-lg border border-border">{children}</ul>
    </section>
  );
}
