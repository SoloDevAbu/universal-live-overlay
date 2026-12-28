import { Badge } from "@/components/ui";
import { useLicenseStore } from "@/stores/license";

/** "Free" or "Pro" beside the link to the license screen. */
export function LicenseBadge() {
  const status = useLicenseStore((store) => store.status);
  if (!status) return null;
  const pro = status.tier === "pro";
  // Without a free version there is no "Free" to be on, only a key to enter.
  const label = pro ? "Pro" : status.capabilities.maxOverlays === 0 ? "No key" : "Free";
  return (
    <span className="ml-auto">
      <Badge tone={pro ? "accent" : "neutral"}>{label}</Badge>
    </span>
  );
}
