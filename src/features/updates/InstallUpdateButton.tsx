import { useState } from "react";
import { Button, type ButtonProps, ConfirmDialog } from "@/components/ui";
import { overlayCountText } from "@/lib/format";
import { useOverlayList } from "@/stores/overlays";
import { useUpdatesStore } from "@/stores/updates";

/** Installs the downloaded version, after telling what that does to the open overlays. */
export function InstallUpdateButton({ size }: Pick<ButtonProps, "size">) {
  const install = useUpdatesStore((store) => store.install);
  const count = useOverlayList().length;
  const [confirming, setConfirming] = useState(false);
  return (
    <>
      <Button size={size} variant="primary" onClick={() => setConfirming(true)}>
        Restart and install
      </Button>
      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        title="Install the update now?"
        description={
          count === 0
            ? "The app closes, installs the new version and opens again."
            : `The app closes, installs the new version and opens again. This closes the ${overlayCountText(count)} you have open. Save them as a layout first if you want them back.`
        }
        confirmLabel="Restart and install"
        confirmVariant="primary"
        onConfirm={() => void install()}
      />
    </>
  );
}
