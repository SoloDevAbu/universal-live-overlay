import { ShieldAlert, X } from "lucide-react";
import { useState } from "react";
import {
  Button,
  ConfirmDialog,
  IconButton,
  List,
  ListItem,
  PageHeader,
  Section,
  ShortcutKeys,
} from "@/components/ui";
import { useOverlaysStore } from "@/stores/overlays";
import {
  EMERGENCY_ACTION_ID,
  GLOBAL_ACTIONS,
  overlayActionId,
  type ShortcutAction,
  useShortcutsStore,
} from "@/stores/shortcuts";
import { showToast } from "@/stores/toasts";
import { ShortcutRecorderDialog } from "./ShortcutRecorderDialog";

export function ShortcutsScreen() {
  const bindings = useShortcutsStore((store) => store.bindings);
  const assign = useShortcutsStore((store) => store.assign);
  const resetAll = useShortcutsStore((store) => store.resetAll);
  const overlays = useOverlaysStore((store) => store.overlays);
  const [editing, setEditing] = useState<ShortcutAction>();
  const [confirmingReset, setConfirmingReset] = useState(false);

  const overlayActions: ShortcutAction[] = overlays.map((overlay) => ({
    id: overlayActionId(overlay.id),
    label: overlay.name,
    description: "Hide or show this overlay.",
  }));
  const allActions = [...GLOBAL_ACTIONS, ...overlayActions];

  function renderRow(action: ShortcutAction) {
    const shortcut = bindings[action.id] ?? null;
    const isEmergency = action.id === EMERGENCY_ACTION_ID;
    return (
      <ListItem
        key={action.id}
        leading={
          isEmergency ? (
            <ShieldAlert className="size-4 text-danger" aria-hidden="true" />
          ) : undefined
        }
        title={action.label}
        description={action.description}
        actions={
          <>
            {shortcut ? (
              <ShortcutKeys shortcut={shortcut} />
            ) : (
              <span className="text-muted text-xs">Not set</span>
            )}
            <Button
              size="sm"
              className="ml-2"
              aria-label={`Change shortcut for ${action.label}`}
              onClick={() => setEditing(action)}
            >
              Change
            </Button>
            {/* The emergency shortcut can be changed but never removed. */}
            {isEmergency ? (
              <span className="w-8" />
            ) : (
              <IconButton
                label={`Remove shortcut for ${action.label}`}
                disabled={!shortcut}
                onClick={() => assign(action.id, null)}
              >
                <X aria-hidden="true" />
              </IconButton>
            )}
          </>
        }
      />
    );
  }

  return (
    <>
      <PageHeader
        title="Keyboard shortcuts"
        description="These work from any app, even when this window is closed."
        actions={<Button onClick={() => setConfirmingReset(true)}>Reset to defaults</Button>}
      />

      <Section title="Everywhere">
        <List label="Global shortcuts">{GLOBAL_ACTIONS.map(renderRow)}</List>
      </Section>

      <Section
        title="Single overlays"
        description="Hide or show one overlay with its own shortcut."
      >
        {overlayActions.length === 0 ? (
          <p className="rounded-lg border border-border border-dashed px-3.5 py-4 text-muted text-sm">
            Overlays appear here once you create them.
          </p>
        ) : (
          <List label="Overlay shortcuts">{overlayActions.map(renderRow)}</List>
        )}
      </Section>

      {editing ? (
        <ShortcutRecorderDialog
          action={editing}
          actions={allActions}
          bindings={bindings}
          onClose={() => setEditing(undefined)}
          onSave={(shortcut, replacedActionId) => {
            if (replacedActionId) assign(replacedActionId, null);
            assign(editing.id, shortcut);
          }}
        />
      ) : null}

      <ConfirmDialog
        open={confirmingReset}
        onOpenChange={setConfirmingReset}
        title="Reset all shortcuts?"
        description="Every shortcut goes back to its default, and shortcuts for single overlays are removed."
        confirmLabel="Reset"
        onConfirm={() => {
          resetAll();
          showToast({ title: "Shortcuts reset to defaults" });
        }}
      />
    </>
  );
}
