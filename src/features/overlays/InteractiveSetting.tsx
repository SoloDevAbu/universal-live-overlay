import { TriangleAlert } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button, Dialog, Switch } from "@/components/ui";
import { ProSettingRow } from "@/features/license/ProSettingRow";
import { openSystemSettings } from "@/features/permission/openSystemSettings";
import type { InputRefusal } from "@/ipc/bindings/InputRefusal";
import type { OverlayInfo, OverlayPatch } from "@/ipc/commands";
import { useAppInfoStore } from "@/stores/appInfo";
import { useCaptureStore } from "@/stores/capture";

/** Why the source did not take the last click, and what the user can do. */
const REFUSED: Record<InputRefusal, string> = {
  permissionMissing: "The app is no longer allowed to pass clicks on. Turn this off and on again.",
  elevated: "The source runs as administrator, so Windows does not let other apps click in it.",
  notResponding: "The source is not responding.",
  windowFrame: "Title bars and window edges can't be clicked from an overlay, only the content.",
  sourceHidden: "The source is minimized or hidden. Bring it back to click in it.",
  ownWindow: "That was a window of this app. Click it directly.",
  protected: "The source is protected and takes no clicks from other apps.",
  disabled: "The source takes no clicks right now. It may be waiting for an answer in a dialog.",
  notAccepted: "The source only takes clicks from the real mouse. Use its own window instead.",
  failed: "The last click did not reach the source.",
};

interface InteractiveSettingProps {
  overlay: OverlayInfo;
  change: (patch: OverlayPatch) => void;
}

/** The switch for interactive mode, with the permission it needs on macOS. */
export function InteractiveSetting({ overlay, change }: InteractiveSettingProps) {
  const capabilities = useCaptureStore((store) => store.status?.capabilities);
  const platform = useAppInfoStore((store) =>
    store.state.status === "ready" ? store.state.info.platform : undefined,
  );
  const [explaining, setExplaining] = useState(false);

  if (!capabilities?.canForwardInput) return null;

  async function toggle(interactive: boolean) {
    // The user can have changed the permission in the system's settings.
    if (interactive && capabilities?.inputNeedsPermission) {
      await useCaptureStore.getState().loadStatus();
      if (useCaptureStore.getState().status?.inputPermission === "denied") {
        setExplaining(true);
        return;
      }
    }
    change({ interactive });
  }

  const refused = overlay.interactive ? overlay.inputRefused : null;

  return (
    <ProSettingRow
      feature="interactiveMode"
      onReset={overlay.interactive ? () => change({ interactive: false }) : undefined}
      label="Interactive"
      description={
        <>
          Clicks and scrolling go to the source, but not typing. To move the overlay, hold{" "}
          {platform === "macos" ? "Option" : "Alt"} and drag it.
          {platform === "macos"
            ? " Some apps, such as Safari, take left clicks only while they are in front."
            : null}
          <span role="status">
            {refused ? (
              <span className="mt-1 flex items-start gap-1.5 text-text">
                <TriangleAlert
                  className="mt-0.5 size-3.5 shrink-0 text-danger"
                  aria-hidden="true"
                />
                {REFUSED[refused]}
              </span>
            ) : null}
          </span>
        </>
      }
    >
      {({ labelId, descriptionId }) => (
        <>
          <Switch
            aria-labelledby={labelId}
            aria-describedby={descriptionId}
            checked={overlay.interactive}
            disabled={overlay.state === "sourceLost"}
            onCheckedChange={(interactive) => void toggle(interactive)}
          />
          <PermissionDialog
            open={explaining}
            onOpenChange={setExplaining}
            onGranted={() => {
              setExplaining(false);
              change({ interactive: true });
            }}
          />
        </>
      )}
    </ProSettingRow>
  );
}

interface PermissionDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onGranted: () => void;
}

/** Explains the Accessibility permission before the system asks for it. */
function PermissionDialog({ open, onOpenChange, onGranted }: PermissionDialogProps) {
  const requestInputPermission = useCaptureStore((store) => store.requestInputPermission);
  const loadStatus = useCaptureStore((store) => store.loadStatus);
  const [asked, setAsked] = useState(false);
  const [busy, setBusy] = useState(false);
  // Whether the user still wants it when an answer arrives.
  const wanted = useRef(false);
  useEffect(() => {
    wanted.current = open;
    return () => {
      wanted.current = false;
    };
  }, [open]);

  async function run(action: () => Promise<void>) {
    setBusy(true);
    await action();
    setBusy(false);
    setAsked(true);
    if (wanted.current && useCaptureStore.getState().status?.inputPermission === "granted") {
      onGranted();
    }
  }

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title="Allow the app to pass your clicks on"
      description="macOS asks for your permission before an app can click in another one. The app only passes on what you do on an overlay you made interactive."
      footer={
        <>
          <Button onClick={() => onOpenChange(false)}>Cancel</Button>
          {asked ? (
            <Button onClick={() => void openSystemSettings("accessibility")}>
              Open System Settings
            </Button>
          ) : null}
          <Button
            variant="primary"
            disabled={busy}
            onClick={() => void run(asked ? loadStatus : requestInputPermission)}
          >
            {asked ? "Check again" : "Continue"}
          </Button>
        </>
      }
    >
      <p className="text-sm" role="status">
        {asked
          ? "Not allowed yet. Open System Settings, then Privacy & Security, then Accessibility, and turn on Universal Live Overlay. If it is on already, quit the app and open it again."
          : "Next, macOS opens a message. Choose Open System Settings there and turn on Universal Live Overlay under Accessibility."}
      </p>
    </Dialog>
  );
}
