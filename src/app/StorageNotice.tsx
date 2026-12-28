import { TriangleAlert } from "lucide-react";
import { Button, Dialog } from "@/components/ui";
import { useStorageStore } from "@/stores/storage";
import { useUpdatesStore } from "@/stores/updates";

/**
 * Tells the user when the settings database did not come up well.
 *
 * A damaged file that was replaced is told once, in a dialog the user has to
 * answer; only then is it recorded as seen. A database that cannot be used at
 * all stays visible as a banner for the whole session, because every change
 * made meanwhile is lost when the app closes.
 */
export function StorageNotice() {
  const status = useStorageStore((store) => store.status);
  const acknowledgeRecovery = useStorageStore((store) => store.acknowledgeRecovery);
  const supportsUpdates = useUpdatesStore((store) => store.status?.supported);
  if (!status) return null;

  if (status.health === "recoveredFromCorruption") {
    return (
      <Dialog
        open
        // Closing it any way counts as having read it.
        onOpenChange={(open) => {
          if (!open) void acknowledgeRecovery();
        }}
        title="Your settings were reset"
        description={
          <>
            The file that holds your settings, shortcuts and saved layouts was damaged and could not
            be read. The app has set it aside and started with a new one, so your earlier choices
            are back to their defaults.
            {supportsUpdates
              ? " The daily check for updates is on again, too; you can switch it off under Settings."
              : ""}
            {status.persistent ? "" : " Changes made now will not be kept after the app closes."}
          </>
        }
        footer={
          <Button variant="primary" onClick={() => void acknowledgeRecovery()}>
            OK
          </Button>
        }
      />
    );
  }

  if (status.persistent) return null;

  return (
    <div
      role="alert"
      className="flex items-start gap-2.5 border-border border-b bg-surface-raised px-8 py-2.5 text-sm"
    >
      <TriangleAlert className="mt-0.5 size-4 shrink-0 text-warning" aria-hidden="true" />
      <p>
        <span className="font-medium">Changes will not be saved this time. </span>
        <span className="text-muted">
          {status.health === "temporaryNewerDatabase"
            ? "Your settings were written by a newer version of the app. Update the app to use them again; they have not been changed."
            : "The settings file could not be opened, so the app is running on defaults. Your file has not been changed. Restarting the app may help."}
        </span>
      </p>
    </div>
  );
}
