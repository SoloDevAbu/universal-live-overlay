import { type ReactNode, useRef, useState } from "react";
import { Button, Dialog } from "@/components/ui";
import type { LayoutInfo } from "@/ipc/commands";
import { overlayCountText } from "@/lib/format";
import { useLayoutsStore } from "@/stores/layouts";
import { useOverlayList } from "@/stores/overlays";

export interface RestoreLayout {
  /** Opens a layout, after asking what becomes of the overlays that are open. */
  restore: (layout: LayoutInfo) => void;
  /** Has to be rendered by the screen. */
  dialog: ReactNode;
}

/** Restoring a layout, for every screen that offers it. */
export function useRestoreLayout(): RestoreLayout {
  const restore = useLayoutsStore((store) => store.restore);
  const open = useOverlayList().length;
  const [asking, setAsking] = useState<LayoutInfo>();
  // One at a time: a second click would open the layout twice.
  const busy = useRef(false);

  async function run(layout: LayoutInfo, keepOpen: boolean) {
    setAsking(undefined);
    busy.current = true;
    await restore(layout, keepOpen);
    busy.current = false;
  }

  return {
    restore: (layout) => {
      if (busy.current) return;
      if (open > 0) setAsking(layout);
      else void run(layout, false);
    },
    dialog: asking ? (
      <Dialog
        open
        onOpenChange={(isOpen) => {
          if (!isOpen) setAsking(undefined);
        }}
        title={`Restore "${asking.name}"?`}
        description={`${overlayCountText(open)} ${open === 1 ? "is" : "are"} open now. Replacing closes ${open === 1 ? "it" : "them"}; what is not saved in a layout is lost.`}
        footer={
          <>
            <Button onClick={() => setAsking(undefined)}>Cancel</Button>
            <Button onClick={() => void run(asking, true)}>Keep both</Button>
            <Button variant="primary" onClick={() => void run(asking, false)}>
              Replace
            </Button>
          </>
        }
      />
    ) : null,
  };
}
