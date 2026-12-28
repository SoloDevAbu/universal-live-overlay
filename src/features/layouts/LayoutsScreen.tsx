import {
  ArrowDown,
  ArrowUp,
  Ellipsis,
  Layers,
  LayoutGrid,
  Pencil,
  RefreshCw,
  Trash2,
  TriangleAlert,
} from "lucide-react";
import { type FormEvent, useRef, useState } from "react";
import {
  Button,
  buttonClasses,
  ConfirmDialog,
  Dialog,
  EmptyState,
  IconButton,
  List,
  ListItem,
  Menu,
  PageHeader,
  TextField,
} from "@/components/ui";
import type { LayoutInfo } from "@/ipc/commands";
import { cn } from "@/lib/cn";
import { describeError } from "@/lib/errors";
import { formatDate, overlayCountText } from "@/lib/format";
import { LAYOUT_NAME_MAX_LENGTH, useLayoutsStore } from "@/stores/layouts";
import { useOverlayList } from "@/stores/overlays";
import { showToast } from "@/stores/toasts";
import { LayoutDetailsDialog } from "./LayoutDetailsDialog";
import { useRestoreLayout } from "./useRestoreLayout";

type OpenDialog =
  | { kind: "save" }
  | { kind: "rename" | "delete" | "update" | "details"; layout: LayoutInfo }
  | undefined;

export function LayoutsScreen() {
  const layouts = useLayoutsStore((store) => store.layouts);
  const unreadable = useLayoutsStore((store) => store.unreadable);
  const reload = useLayoutsStore((store) => store.reload);
  const save = useLayoutsStore((store) => store.save);
  const rename = useLayoutsStore((store) => store.rename);
  const remove = useLayoutsStore((store) => store.remove);
  const update = useLayoutsStore((store) => store.update);
  const move = useLayoutsStore((store) => store.move);
  const { restore, dialog: restoreDialog } = useRestoreLayout();
  const overlayIds = useOverlayList().map((overlay) => overlay.id);
  const overlayCount = overlayIds.length;
  const [dialog, setDialog] = useState<OpenDialog>();
  const close = () => setDialog(undefined);

  const canSave = overlayCount > 0;
  const saveButton = (
    <Button variant="primary" disabled={!canSave} onClick={() => setDialog({ kind: "save" })}>
      Save current layout
    </Button>
  );

  return (
    <>
      <PageHeader
        title="Saved layouts"
        description="A layout remembers which overlays were open and where. It never stores what was on screen."
        actions={saveButton}
      />

      {unreadable && layouts.length === 0 ? (
        <EmptyState
          tone="error"
          icon={<TriangleAlert />}
          title="Your saved layouts could not be read"
          description="They have not been changed. Try again, or restart the app."
          action={<Button onClick={() => void reload()}>Try again</Button>}
        />
      ) : layouts.length === 0 ? (
        <EmptyState
          icon={<LayoutGrid />}
          title="No saved layouts"
          description={
            canSave
              ? "Save the overlays that are open now to bring them back later in one click."
              : "Create an overlay first, then save it here to bring it back later in one click."
          }
        />
      ) : (
        <List label="Saved layouts">
          {layouts.map((layout, index) => (
            <ListItem
              key={layout.id}
              leading={<LayoutGrid className="size-4" aria-hidden="true" />}
              title={layout.name}
              description={`${overlayCountText(layout.overlayCount)} · Saved ${formatDate(layout.updatedAt)}`}
              actions={
                <>
                  <Button
                    size="sm"
                    aria-label={`Restore ${layout.name}`}
                    disabled={layout.overlayCount === 0}
                    onClick={() => restore(layout)}
                  >
                    Restore
                  </Button>
                  <IconButton
                    label={`Rename ${layout.name}`}
                    onClick={() => setDialog({ kind: "rename", layout })}
                  >
                    <Pencil aria-hidden="true" />
                  </IconButton>
                  <IconButton
                    label={`Delete ${layout.name}`}
                    onClick={() => setDialog({ kind: "delete", layout })}
                  >
                    <Trash2 aria-hidden="true" />
                  </IconButton>
                  <Menu
                    trigger={
                      <button
                        type="button"
                        aria-label={`More actions for ${layout.name}`}
                        className={cn(buttonClasses("ghost", "md"), "w-8 px-0")}
                      >
                        <Ellipsis aria-hidden="true" />
                      </button>
                    }
                    items={[
                      {
                        label: "Show its overlays",
                        icon: <Layers aria-hidden="true" />,
                        onSelect: () => setDialog({ kind: "details", layout }),
                      },
                      {
                        label: "Replace with open overlays",
                        icon: <RefreshCw aria-hidden="true" />,
                        disabled: !canSave,
                        onSelect: () => setDialog({ kind: "update", layout }),
                      },
                      {
                        label: "Move up",
                        icon: <ArrowUp aria-hidden="true" />,
                        disabled: index === 0,
                        onSelect: () => void move(layout.id, -1),
                      },
                      {
                        label: "Move down",
                        icon: <ArrowDown aria-hidden="true" />,
                        disabled: index === layouts.length - 1,
                        onSelect: () => void move(layout.id, 1),
                      },
                    ]}
                  />
                </>
              }
            />
          ))}
        </List>
      )}

      {dialog?.kind === "save" ? (
        <NameDialog
          title="Save current layout"
          description={`Saves the ${overlayCountText(overlayCount)} open now.`}
          initialName=""
          submitLabel="Save"
          onClose={close}
          onSubmit={async (name) => {
            await save(name, overlayIds);
            showToast({ tone: "success", title: `Saved "${name}"` });
          }}
        />
      ) : null}
      {dialog?.kind === "rename" ? (
        <NameDialog
          title="Rename layout"
          initialName={dialog.layout.name}
          submitLabel="Rename"
          onClose={close}
          onSubmit={(name) => rename(dialog.layout.id, name)}
        />
      ) : null}
      <ConfirmDialog
        open={dialog?.kind === "delete"}
        onOpenChange={(open) => {
          if (!open) close();
        }}
        title={dialog?.kind === "delete" ? `Delete "${dialog.layout.name}"?` : "Delete layout?"}
        description="The layout is deleted for good. Overlays that are open stay open."
        confirmLabel="Delete"
        onConfirm={() => {
          if (dialog?.kind !== "delete") return;
          void remove(dialog.layout.id).then((removed) => {
            if (removed) showToast({ title: "Layout deleted" });
          });
        }}
      />
      {dialog?.kind === "update" ? (
        <ConfirmDialog
          open
          onOpenChange={(open) => {
            if (!open) close();
          }}
          title={`Replace what is saved in "${dialog.layout.name}"?`}
          description={`The layout then holds the ${overlayCountText(overlayCount)} open now. What it held before is gone.`}
          confirmLabel="Replace"
          confirmVariant="primary"
          onConfirm={() => {
            const { layout } = dialog;
            void update(layout.id, overlayIds).then((updated) => {
              if (updated) showToast({ tone: "success", title: `Updated "${layout.name}"` });
            });
          }}
        />
      ) : null}
      {dialog?.kind === "details" ? (
        <LayoutDetailsDialog layout={dialog.layout} onClose={close} />
      ) : null}
      {restoreDialog}
    </>
  );
}

interface NameDialogProps {
  title: string;
  description?: string;
  initialName: string;
  submitLabel: string;
  /** A rejection stays in the dialog as the reason why the name was not taken. */
  onSubmit: (name: string) => Promise<void>;
  onClose: () => void;
}

/** Asks for a layout name. Mounted only while open, so it always starts fresh. */
function NameDialog({
  title,
  description,
  initialName,
  submitLabel,
  onSubmit,
  onClose,
}: NameDialogProps) {
  const [name, setName] = useState(initialName);
  const [error, setError] = useState<string>();
  const busy = useRef(false);

  async function submit(event: FormEvent) {
    event.preventDefault();
    const trimmed = name.trim();
    if (busy.current) return;
    if (trimmed === "") {
      setError("Enter a name.");
      return;
    }
    busy.current = true;
    try {
      await onSubmit(trimmed);
      onClose();
    } catch (reason) {
      setError(describeError(reason));
      busy.current = false;
    }
  }

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title={title}
      description={description}
    >
      <form onSubmit={(event) => void submit(event)} noValidate>
        <TextField
          label="Name"
          value={name}
          maxLength={LAYOUT_NAME_MAX_LENGTH}
          error={error}
          onChange={(event) => {
            setName(event.target.value);
            setError(undefined);
          }}
        />
        <div className="mt-5 flex justify-end gap-2">
          <Button onClick={onClose}>Cancel</Button>
          <Button type="submit" variant="primary">
            {submitLabel}
          </Button>
        </div>
      </form>
    </Dialog>
  );
}
