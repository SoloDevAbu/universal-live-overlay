import type { ReactNode } from "react";
import { cn } from "@/lib/cn";

export interface ListProps {
  /** Name of the list, for screen readers. */
  label: string;
  children: ReactNode;
  className?: string;
}

/** A bordered group of rows. */
export function List({ label, children, className }: ListProps) {
  return (
    <ul
      aria-label={label}
      className={cn(
        "divide-y divide-border overflow-hidden rounded-lg border border-border bg-surface",
        className,
      )}
    >
      {children}
    </ul>
  );
}

export interface ListItemProps {
  /** Icon or thumbnail at the start of the row. */
  leading?: ReactNode;
  title: ReactNode;
  description?: ReactNode;
  /** Show a long description in full, on several lines, instead of cutting it off. */
  wrapDescription?: boolean;
  /** Controls at the end of the row. */
  actions?: ReactNode;
  className?: string;
}

export function ListItem({
  leading,
  title,
  description,
  wrapDescription = false,
  actions,
  className,
}: ListItemProps) {
  return (
    <li className={cn("flex min-h-13 items-center gap-3 px-3.5 py-2.5", className)}>
      {leading ? <div className="shrink-0 text-muted">{leading}</div> : null}
      <div className="min-w-0 flex-1">
        <div className="truncate font-medium">{title}</div>
        {description ? (
          <div className={cn("text-muted text-xs", !wrapDescription && "truncate")}>
            {description}
          </div>
        ) : null}
      </div>
      {actions ? <div className="flex shrink-0 items-center gap-1">{actions}</div> : null}
    </li>
  );
}
