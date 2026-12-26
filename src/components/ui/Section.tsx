import { type ReactNode, useId } from "react";
import { cn } from "@/lib/cn";

export interface SectionProps {
  title: string;
  description?: string;
  /** Shown at the right of the title. */
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
}

/** A titled part of a screen. The title names the region for screen readers. */
export function Section({ title, description, actions, children, className }: SectionProps) {
  const headingId = useId();
  return (
    <section aria-labelledby={headingId} className={cn("mb-8", className)}>
      <div className="mb-2.5 flex items-end justify-between gap-4">
        <div>
          <h2 id={headingId} className="font-semibold text-sm">
            {title}
          </h2>
          {description ? <p className="mt-0.5 text-muted text-xs">{description}</p> : null}
        </div>
        {actions}
      </div>
      {children}
    </section>
  );
}
