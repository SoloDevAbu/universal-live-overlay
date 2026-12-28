import { Lock } from "lucide-react";
import type { ReactNode } from "react";
import { Link } from "react-router";
import { LICENSE_ROUTE } from "@/app/routes";
import { Button } from "@/components/ui";

/** Takes the place of a control the user's version does not include. */
export function ProLink({ label }: { label: string }) {
  return (
    <Button asChild size="sm">
      <Link to={LICENSE_ROUTE.path} aria-label={`${label} is part of Pro`}>
        <Lock aria-hidden="true" />
        Pro
      </Link>
    </Button>
  );
}

/** Says why something cannot be done in the user's version, and where to change that. */
export function ProNotice({ children }: { children: ReactNode }) {
  return (
    <div
      role="status"
      className="mb-5 flex items-center gap-3 rounded-lg border border-border bg-surface-raised px-3.5 py-2.5 text-sm"
    >
      <Lock className="size-4 shrink-0 text-accent" aria-hidden="true" />
      <div className="min-w-0 flex-1">{children}</div>
      <Button asChild size="sm">
        <Link to={LICENSE_ROUTE.path}>Unlock Pro</Link>
      </Button>
    </div>
  );
}
