import { LayoutGrid, Pencil, Trash2 } from "lucide-react";
import { type FormEvent, useState } from "react";
import {
  Button,
  ConfirmDialog,
  Dialog,
  EmptyState,
  IconButton,
  List,
  ListItem,
  PageHeader,
  TextField,
} from "@/components/ui";
import type { Layout } from "@/ipc/models";
import { formatDate, overlayCountText } from "@/lib/format";
import { LAYOUT_NAME_MAX_LENGTH, useLayoutsStore } from "@/stores/layouts";
import { useOverlaysStore } from "@/stores/overlays";
import { showToast } from "@/stores/toasts";

type OpenDialog =
  | { kind: "save" }
  | { kind: "rename"; layout: Layout }
  | { kind: "delete"; layout: Layout }
  | undefined;

export function LayoutsScreen() {
  const layouts = useLayoutsStore((store) => store.layouts);
  const save = useLayoutsStore((store) => store.save);
  const rename = useLayoutsStore((store) => store.rename);
  const remove = useLayoutsStore((store) => store.remove);
  const overlayCount = useOverlaysStore((store) => store.overlays.length);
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

      {layouts.length === 0 ? (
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
          {layouts.map((layout) => (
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
                    onClick={() =>
                      showToast({ tone: "success", title: `Restored "${layout.name}"` })
                    }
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
          onSubmit={(name) => {
            save(name, overlayCount);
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
          remove(dialog.layout.id);
          showToast({ title: "Layout deleted" });
        }}
      />
    </>
  );
}

interface NameDialogProps {
  title: string;
  description?: string;
  initialName: string;
  submitLabel: string;
  onSubmit: (name: string) => void;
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
  const [showError, setShowError] = useState(false);
  const trimmed = name.trim();

  function submit(event: FormEvent) {
    event.preventDefault();
    if (trimmed === "") {
      setShowError(true);
      return;
    }
    onSubmit(trimmed);
    onClose();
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
      <form onSubmit={submit} noValidate>
        <TextField
          label="Name"
          value={name}
          maxLength={LAYOUT_NAME_MAX_LENGTH}
          error={showError && trimmed === "" ? "Enter a name." : undefined}
          onChange={(event) => setName(event.target.value)}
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
