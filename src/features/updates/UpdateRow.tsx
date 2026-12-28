import { Button } from "@/components/ui";
import type { UpdateProblem } from "@/ipc/bindings/UpdateProblem";
import type { UpdateStatus } from "@/ipc/commands";
import { formatDate } from "@/lib/format";
import { useAppInfoStore } from "@/stores/appInfo";
import { useSettingsStore } from "@/stores/settings";
import { useUpdatesStore } from "@/stores/updates";
import { InstallUpdateButton } from "./InstallUpdateButton";

const PROBLEM_TEXT: Record<UpdateProblem, string> = {
  offline: "The update server could not be reached. Check your internet connection and try again.",
  badAnswer: "The update server gave an answer the app does not understand. Try again later.",
  notGenuine:
    "The download could not be confirmed as genuine, so it was thrown away. Nothing was installed. Try again later.",
  installFailed: "The update could not be installed. You still have the version from before.",
};

function stateText(status: UpdateStatus, allowed: boolean): string {
  const version = status.update?.version;
  switch (status.stage) {
    case "checking":
      return "Looking for a new version…";
    case "available":
      return `Version ${version} is available`;
    case "downloading":
      return `Downloading version ${version}…`;
    case "ready":
      return `Version ${version} is ready to install`;
    case "installing":
      return "Installing the update…";
    case "idle":
      if (!allowed) return "The app does not look for updates";
      if (status.problem === "installFailed") return "The last update did not work";
      if (status.problem) return "The app could not look for updates";
      return status.checkedAt === null ? "Not checked yet" : "You have the newest version";
  }
}

/** How far an update is, with the one thing to do next. Part of the settings. */
export function UpdateRow() {
  const status = useUpdatesStore((store) => store.status);
  const check = useUpdatesStore((store) => store.check);
  const download = useUpdatesStore((store) => store.download);
  const allowed = useSettingsStore((store) => store.settings.checkForUpdates);
  const platform = useAppInfoStore(({ state }) =>
    state.status === "ready" ? state.info.platform : undefined,
  );

  if (!status) return null;
  if (!status.supported) {
    return (
      <li className="px-3.5 py-2.5 text-muted text-xs">
        This copy of the app has no update server set up, so it never goes online.
      </li>
    );
  }

  const { stage, update, problem, checkedAt, progressPercent } = status;
  const busy = stage === "checking" || stage === "downloading" || stage === "installing";
  return (
    <li className="px-3.5 py-2.5">
      <div className="flex min-h-8 items-center justify-between gap-6">
        <div>
          <p role="status" className="font-medium">
            {stateText(status, allowed)}
          </p>
          {checkedAt !== null && stage === "idle" && allowed ? (
            <p className="text-muted text-xs">Last checked on {formatDate(checkedAt)}</p>
          ) : null}
        </div>
        {stage === "available" ? (
          <Button size="sm" variant="primary" onClick={() => void download()}>
            Download
          </Button>
        ) : stage === "ready" ? (
          <InstallUpdateButton size="sm" />
        ) : allowed && (stage === "idle" || stage === "checking") ? (
          <Button size="sm" disabled={busy} onClick={() => void check()}>
            Check now
          </Button>
        ) : null}
      </div>
      {stage === "downloading" ? (
        <progress
          aria-label="Download"
          className="ulo-progress mt-2 block h-1.5 w-full"
          max={100}
          // Without a value the bar says that it is working.
          {...(progressPercent === null ? {} : { value: progressPercent })}
        />
      ) : null}
      {problem ? (
        <p role="alert" className="mt-1 text-danger text-xs">
          {PROBLEM_TEXT[problem]}
          {problem === "installFailed" && platform === "macos"
            ? " Make sure the app is in your Applications folder."
            : ""}
        </p>
      ) : null}
      {update?.notes ? (
        <details className="mt-2 text-sm">
          <summary className="w-fit cursor-pointer text-muted text-xs">What is new</summary>
          <p data-selectable="" className="mt-1.5 whitespace-pre-line text-muted text-xs">
            {update.notes}
          </p>
        </details>
      ) : null}
    </li>
  );
}
