import type { ReactNode } from "react";
import { cn } from "@/lib/cn";

export interface EmptyStateProps {
  icon?: ReactNode;
  title: string;
  description?: ReactNode;
  /** What the user can do next. */
  action?: ReactNode;
  /** "error" is announced immediately by screen readers. */
  tone?: "neutral" | "error";
  className?: string;
}

/** Shown where content would be when there is none, with a way forward. */
export function EmptyState({
  icon,
  title,
  description,
  action,
  tone = "neutral",
  className,
}: EmptyStateProps) {
  return (
    <div
      role={tone === "error" ? "alert" : undefined}
      className={cn(
        "flex flex-col items-center justify-center rounded-xl border border-border border-dashed px-6 py-10 text-center",
        className,
      )}
    >
      {icon ? (
        <div
          className={cn(
            "mb-3 flex size-10 items-center justify-center rounded-full bg-surface-raised [&_svg]:size-5",
            tone === "error" ? "text-danger" : "text-muted",
          )}
          aria-hidden="true"
        >
          {icon}
        </div>
      ) : null}
      <p className="font-medium">{title}</p>
      {description ? <p className="mt-1 max-w-sm text-muted text-sm">{description}</p> : null}
      {action ? <div className="mt-4 flex gap-2">{action}</div> : null}
    </div>
  );
}
