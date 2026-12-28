import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Badge, Button, Dialog, IconButton, List, ListItem, ShortcutKeys } from "@/components/ui";
import { SOURCE_KIND_ICONS, sourceKindOf, sourceText } from "@/features/overlays/presentation";
import {
  getLayoutDetails,
  type LayoutDetails,
  type LayoutInfo,
  removeLayoutItem,
} from "@/ipc/commands";
import { describeError } from "@/lib/errors";
import { overlayCountText } from "@/lib/format";

interface LayoutDetailsDialogProps {
  layout: LayoutInfo;
  onClose: () => void;
}

/** What is saved in a layout, with a way to take single overlays out of it. */
export function LayoutDetailsDialog({ layout, onClose }: LayoutDetailsDialogProps) {
  const [details, setDetails] = useState<LayoutDetails>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const closeRef = useRef<HTMLButtonElement>(null);
  const { id } = layout;

  useEffect(() => {
    let current = true;
    getLayoutDetails(id).then(
      (answer) => {
        if (current) setDetails(answer);
      },
      (reason) => {
        if (current) setError(describeError(reason));
      },
    );
    return () => {
      current = false;
    };
  }, [id]);

  async function remove(item: number) {
    setBusy(true);
    try {
      setDetails(await removeLayoutItem(id, item));
      setError(undefined);
      // The pressed button went away with its row.
      closeRef.current?.focus();
    } catch (reason) {
      setError(describeError(reason));
    }
    setBusy(false);
  }

  const items = details?.items ?? [];
  const unreadable = details?.unreadableItems ?? 0;

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title={`Overlays in "${layout.name}"`}
      description="Only settings and the names of sources are saved, never what was on screen."
      footer={
        <Button ref={closeRef} onClick={onClose}>
          Done
        </Button>
      }
    >
      {items.length > 0 ? (
        <List label="Overlays in this layout" className="max-h-72 overflow-y-auto">
          {items.map((item) => {
            const Icon = SOURCE_KIND_ICONS[sourceKindOf(item)];
            return (
              <ListItem
                key={item.id}
                leading={<Icon className="size-4" aria-hidden="true" />}
                title={item.name}
                description={sourceText(item)}
                actions={
                  <>
                    {item.sensitive ? <Badge tone="warning">Sensitive</Badge> : null}
                    {item.shortcut ? <ShortcutKeys shortcut={item.shortcut} /> : null}
                    <IconButton
                      label={`Take ${item.name} out of the layout`}
                      disabled={busy}
                      onClick={() => void remove(item.id)}
                    >
                      <X aria-hidden="true" />
                    </IconButton>
                  </>
                }
              />
            );
          })}
        </List>
      ) : null}
      {details && items.length === 0 && unreadable === 0 ? (
        <p className="text-muted">This layout has no overlays any more.</p>
      ) : null}
      {unreadable > 0 ? (
        <p className="mt-3 text-muted text-xs">
          {overlayCountText(unreadable)} cannot be read by this version of the app.
        </p>
      ) : null}
      {error ? (
        <p role="alert" className="mt-3 text-danger text-sm">
          {error}
        </p>
      ) : null}
    </Dialog>
  );
}
