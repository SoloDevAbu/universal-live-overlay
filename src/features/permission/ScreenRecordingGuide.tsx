import { useEffect, useState } from "react";
import { Button } from "@/components/ui";
import { openPermissionSettings, restartApp } from "@/ipc/commands";
import { describeError } from "@/lib/errors";
import { useCaptureStore } from "@/stores/capture";
import { showToast } from "@/stores/toasts";

/** Whether the system wants a permission for capturing that the app does not have. */
export function useNeedsScreenRecording(): boolean {
  return useCaptureStore(({ status }) =>
    Boolean(
      status?.capabilities.captureSupported &&
        status.capabilities.needsPermission &&
        status.permission === "denied",
    ),
  );
}

function reportFailure(title: string) {
  return (error: unknown) =>
    showToast({
      tone: "error",
      title,
      description: describeError(error, "Open System Settings by hand."),
    });
}

export interface ScreenRecordingGuideProps {
  /** Called when the user asks to look again, and when they come back to the window. */
  onCheck: () => Promise<void>;
}

/**
 * How to give the app the Screen Recording permission (macOS). The first
 * button asks the system, which only ever shows its own prompt once. After
 * that the way leads through System Settings, and because the system applies
 * the change to a new start of the app only, the last step restarts it.
 */
export function ScreenRecordingGuide({ onCheck }: ScreenRecordingGuideProps) {
  const refused = useCaptureStore((store) => store.permissionRefused);
  const requestPermission = useCaptureStore((store) => store.requestPermission);
  const [busy, setBusy] = useState(false);

  // The user comes back from System Settings: look without being asked.
  useEffect(() => {
    const check = () => void onCheck();
    window.addEventListener("focus", check);
    return () => window.removeEventListener("focus", check);
  }, [onCheck]);

  async function run(action: () => Promise<void>) {
    setBusy(true);
    try {
      await action();
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="text-left">
      {refused ? null : (
        <Button
          variant="primary"
          disabled={busy}
          onClick={() => void run(requestPermission)}
          className="mb-4"
        >
          Allow screen recording
        </Button>
      )}
      <p className="text-muted text-sm">
        {refused
          ? "macOS asks only once. To allow it now:"
          : "If macOS does not ask, or you said no before:"}
      </p>
      <ol className="mt-1.5 list-decimal space-y-1 pl-5 text-sm marker:text-muted">
        <li>
          Open System Settings, then Privacy & Security, then Screen & System Audio Recording.
        </li>
        <li>Turn on Universal Live Overlay.</li>
        <li>
          Quit and reopen the app. macOS applies the change only after you quit the app and open it
          again.
        </li>
      </ol>
      <div className="mt-3 flex flex-wrap gap-2">
        <Button
          size="sm"
          onClick={() =>
            openPermissionSettings("screenRecording").catch(
              reportFailure("System Settings could not be opened"),
            )
          }
        >
          Open System Settings
        </Button>
        <Button
          size="sm"
          onClick={() => restartApp().catch(reportFailure("The app could not be restarted"))}
        >
          Quit and reopen
        </Button>
        <Button size="sm" variant="ghost" disabled={busy} onClick={() => void run(onCheck)}>
          Check again
        </Button>
      </div>
    </div>
  );
}
