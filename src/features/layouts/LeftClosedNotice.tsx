import { LayoutGrid } from "lucide-react";
import { Link, useLocation } from "react-router";
import { Button } from "@/components/ui";
import { useLayoutsStore } from "@/stores/layouts";

/**
 * Says why the last layout is not open although it is to open with the app,
 * until the user has read it. Not on the capture screen: its live preview is
 * a native window over the page and would not move along.
 */
export function LeftClosedNotice() {
  const leftClosed = useLayoutsStore((store) => store.leftClosed);
  const acknowledge = useLayoutsStore((store) => store.acknowledgeLeftClosed);
  const elsewhere = useLocation().pathname !== "/capture";
  if (!leftClosed || !elsewhere) return null;

  return (
    <section
      aria-label="Last layout"
      className="flex items-center gap-2.5 border-border border-b bg-surface-raised px-8 py-2 text-sm"
    >
      <LayoutGrid className="size-4 shrink-0 text-accent" aria-hidden="true" />
      <p role="status" className="min-w-0 flex-1">
        <span className="font-medium">Your last layout was left closed. </span>
        <span className="text-muted">
          The app ended unexpectedly while opening it the last time. You can open it yourself.
        </span>
      </p>
      <Button asChild size="sm">
        <Link to="/layouts" onClick={acknowledge}>
          Show layouts
        </Link>
      </Button>
      <Button size="sm" variant="ghost" onClick={acknowledge}>
        Dismiss
      </Button>
    </section>
  );
}
