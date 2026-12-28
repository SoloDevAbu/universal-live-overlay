import { useCallback, useEffect, useState } from "react";
import { Button, Dialog, List, ListItem } from "@/components/ui";
import {
  type CaptureTarget,
  listRecoveryCandidates,
  type OverlayInfo,
  type SourceCandidate,
} from "@/ipc/commands";
import { describeError } from "@/lib/errors";
import { useOverlaysStore } from "@/stores/overlays";
import { showToast } from "@/stores/toasts";
import { SOURCE_KIND_ICONS, sourceText } from "./presentation";

interface ReconnectDialogProps {
  overlay: OverlayInfo;
  onClose: () => void;
}

/**
 * Lets the user say which window or display a lost overlay belongs to. The
 * app never guesses here: showing the wrong window could reveal something.
 */
export function ReconnectDialog({ overlay, onClose }: ReconnectDialogProps) {
  const reconnect = useOverlaysStore((store) => store.reconnect);
  const [candidates, setCandidates] = useState<SourceCandidate[]>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const { id, config } = overlay;
  const isWindow = config.source.target.kind === "window";
  const Icon = SOURCE_KIND_ICONS[isWindow ? "window" : "monitor"];

  const look = useCallback(async () => {
    try {
      setCandidates(await listRecoveryCandidates(id));
      setError(undefined);
    } catch (reason) {
      setCandidates(undefined);
      setError(describeError(reason));
    }
  }, [id]);

  useEffect(() => {
    void look();
  }, [look]);

  // The app found the source on its own while the dialog was open.
  const found = overlay.state !== "sourceLost";
  useEffect(() => {
    if (found) onClose();
  }, [found, onClose]);

  async function choose(target: CaptureTarget) {
    setBusy(true);
    try {
      await reconnect(id, target);
      showToast({ tone: "success", title: "Reconnected" });
      onClose();
    } catch (reason) {
      // The likely cause is that the choice is gone, so the list is read again.
      await look();
      setError(describeError(reason));
      setBusy(false);
    }
  }

  const rows = (likely: boolean) =>
    (candidates ?? []).filter((candidate) => (candidate.likeness !== "other") === likely);
  const groups = [
    { label: "Most likely", rows: rows(true) },
    { label: isWindow ? "Other windows" : "Other displays", rows: rows(false) },
  ].filter((group) => group.rows.length > 0);

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title={isWindow ? "Choose the window" : "Choose the display"}
      description={
        <>
          "{config.name}" showed {sourceText(config)}. It was not found beyond doubt, so please
          choose what it should show.
          {config.crop && isWindow
            ? " A window too small for the part it showed is shown whole."
            : null}
        </>
      }
      footer={
        <>
          <Button onClick={() => void look()}>Look again</Button>
          <Button onClick={onClose}>Cancel</Button>
        </>
      }
    >
      <div className="max-h-80 space-y-3 overflow-y-auto">
        {groups.map((group) => (
          <div key={group.label}>
            <p className="mb-1.5 font-medium text-muted text-xs">{group.label}</p>
            <List label={group.label}>
              {group.rows.map(({ target, label, appName }) => (
                <ListItem
                  key={target.id}
                  leading={<Icon className="size-4" aria-hidden="true" />}
                  title={label || "Untitled"}
                  description={appName || undefined}
                  actions={
                    <Button
                      size="sm"
                      disabled={busy}
                      aria-label={`Use ${label || appName || "untitled window"}`}
                      onClick={() => void choose(target)}
                    >
                      Use
                    </Button>
                  }
                />
              ))}
            </List>
          </div>
        ))}
        {candidates?.length === 0 ? (
          <p className="text-muted">
            {isWindow
              ? "No windows are open. Open the one you need, then look again."
              : "No displays were found."}
          </p>
        ) : null}
        {error ? (
          <p role="alert" className="text-danger text-sm">
            {error}
          </p>
        ) : null}
      </div>
    </Dialog>
  );
}
