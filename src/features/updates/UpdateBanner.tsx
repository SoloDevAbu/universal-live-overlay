import { ArrowDownToLine } from "lucide-react";
import { useLocation } from "react-router";
import { Button } from "@/components/ui";
import type { UpdateStatus } from "@/ipc/commands";
import { bannerKey, useUpdatesStore } from "@/stores/updates";
import { InstallUpdateButton } from "./InstallUpdateButton";
import { PROBLEM_TEXT } from "./problemText";

function bannerText({ stage, update, progressPercent, problem }: UpdateStatus): string | undefined {
  if (problem === "appDisplaced") return "The app is no longer in its place.";
  if (!update) return undefined;
  switch (stage) {
    case "available":
      return `Version ${update.version} is available.`;
    case "downloading":
      return progressPercent === null
        ? "Downloading the update…"
        : `Downloading the update: ${progressPercent}%`;
    case "ready":
      return `Version ${update.version} is ready to install.`;
    default:
      return undefined;
  }
}

/**
 * Where the banner stays away: the settings say the same in more detail, and
 * the live preview of the capture screen is a native window over the page. It
 * would not move along when the banner comes, and would cover its dialog.
 */
const WITHOUT_BANNER: string[] = ["/settings", "/capture"];

/** Says at the top of a screen that there is a new version, until the user puts it off. */
export function UpdateBanner() {
  const status = useUpdatesStore((store) => store.status);
  const putOff = useUpdatesStore((store) => store.putOff);
  const putOffCurrent = useUpdatesStore((store) => store.putOffCurrent);
  const download = useUpdatesStore((store) => store.download);
  const hidden = WITHOUT_BANNER.includes(useLocation().pathname);

  const text = status && !hidden ? bannerText(status) : undefined;
  const shown = status && text && bannerKey(status) !== putOff ? text : undefined;
  // The percentage is seen, but only the start of the download is read out.
  const spoken = status?.stage === "downloading" && shown ? "Downloading the update…" : shown;
  const problem = status?.problem && shown ? PROBLEM_TEXT[status.problem] : undefined;

  return (
    <>
      <p role="status" className="sr-only">
        {spoken} {problem}
      </p>
      {status && shown ? (
        <section
          aria-label="App update"
          className="flex items-center gap-2.5 border-border border-b bg-surface-raised px-8 py-2 text-sm"
        >
          <ArrowDownToLine className="size-4 shrink-0 text-accent" aria-hidden="true" />
          <p className="min-w-0 flex-1">
            {shown}
            {problem ? <span className="block text-danger">{problem}</span> : null}
          </p>
          {status.stage === "available" ? (
            <Button size="sm" variant="primary" onClick={() => void download()}>
              Download
            </Button>
          ) : null}
          {status.stage === "ready" ? <InstallUpdateButton size="sm" /> : null}
          <Button size="sm" variant="ghost" onClick={putOffCurrent}>
            {status.stage === "downloading" ? "Hide" : "Later"}
          </Button>
        </section>
      ) : null}
    </>
  );
}
