import { ShieldAlert, X } from "lucide-react";
import { useEffect, useState } from "react";
import {
  Badge,
  Button,
  ConfirmDialog,
  IconButton,
  List,
  ListItem,
  PageHeader,
  Section,
  ShortcutKeys,
} from "@/components/ui";
import { ProLink } from "@/features/license/ProLink";
import { isCommandError } from "@/ipc/commands";
import { useIncludes } from "@/stores/license";
import { useOverlayList } from "@/stores/overlays";
import {
  defaultBindings,
  EMERGENCY_ACTION_ID,
  GLOBAL_ACTIONS,
  overlayActionId,
  type ShortcutAction,
  useShortcutsStore,
} from "@/stores/shortcuts";
import { showToast } from "@/stores/toasts";
import { ShortcutRecorderDialog } from "./ShortcutRecorderDialog";

/** What to tell the user when the native side refused a change. */
function failureMessage(error: unknown): string {
  return isCommandError(error) ? error.message : "The shortcut could not be changed.";
}

export function ShortcutsScreen() {
  const bindings = useShortcutsStore((store) => store.bindings);
  const statuses = useShortcutsStore((store) => store.statuses);
  const unreadable = useShortcutsStore((store) => store.unreadable);
  const follow = useShortcutsStore((store) => store.follow);
  const assign = useShortcutsStore((store) => store.assign);
  const reset = useShortcutsStore((store) => store.reset);
  const resetAll = useShortcutsStore((store) => store.resetAll);
  const overlays = useOverlayList();
  const ownShortcuts = useIncludes("customShortcuts");
  const [editing, setEditing] = useState<ShortcutAction>();
  const [confirmingReset, setConfirmingReset] = useState(false);

  useEffect(() => follow(), [follow]);

  const overlayActions: ShortcutAction[] = overlays.map((overlay) => ({
    id: overlayActionId(String(overlay.id)),
    label: overlay.config.name,
    description: "Hide or show this overlay.",
  }));
  const allActions = [...GLOBAL_ACTIONS, ...overlayActions];

  function renderRow(action: ShortcutAction) {
    const shortcut = bindings[action.id] ?? null;
    const defaultShortcut = defaultBindings()[action.id] ?? null;
    const isEmergency = action.id === EMERGENCY_ACTION_ID;
    // The system refused the keys, usually because another program has them.
    const unavailable = shortcut !== null && statuses[action.id] === "unavailable";
    let description = action.description;
    if (unavailable) {
      description = isEmergency
        ? "These keys do not work right now, probably because another program uses them. Choose other keys. Until then, use Emergency recovery in the tray menu."
        : "These keys do not work right now, probably because another program uses them. Choose other keys.";
    }
    return (
      <ListItem
        key={action.id}
        leading={
          isEmergency ? (
            <ShieldAlert className="size-4 text-danger" aria-hidden="true" />
          ) : undefined
        }
        title={action.label}
        description={description}
        wrapDescription
        actions={
          <>
            {unavailable ? <Badge tone="warning">Not working</Badge> : null}
            {shortcut ? (
              <ShortcutKeys shortcut={shortcut} />
            ) : (
              <span className="text-muted text-xs">Not set</span>
            )}
            <span className="ml-2">
              {/* The way out of click-through is never part of Pro. */}
              {ownShortcuts || isEmergency ? (
                <Button
                  size="sm"
                  aria-label={`Change shortcut for ${action.label}`}
                  onClick={() => setEditing(action)}
                >
                  Change
                </Button>
              ) : (
                <span className="flex items-center gap-2">
                  {defaultShortcut && shortcut !== defaultShortcut ? (
                    <Button
                      size="sm"
                      aria-label={`Reset shortcut for ${action.label}`}
                      onClick={() => {
                        reset(action.id).catch((error: unknown) => {
                          showToast({
                            tone: "error",
                            title: "Shortcut not reset",
                            description: failureMessage(error),
                          });
                        });
                      }}
                    >
                      Reset
                    </Button>
                  ) : null}
                  <ProLink label={`Your own shortcut for ${action.label}`} />
                </span>
              )}
            </span>
            {/* The emergency shortcut can be changed but never removed. */}
            {isEmergency ? (
              <span className="w-8" />
            ) : (
              <IconButton
                label={`Remove shortcut for ${action.label}`}
                disabled={!shortcut}
                onClick={() => {
                  assign(action.id, null).catch((error: unknown) => {
                    showToast({
                      tone: "error",
                      title: "Shortcut not removed",
                      description: failureMessage(error),
                    });
                  });
                }}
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

      {unreadable ? (
        <p
          role="alert"
          className="mb-6 rounded-lg border border-border bg-surface-raised px-3.5 py-2.5 text-sm"
        >
          <span className="font-medium">Your shortcuts could not be read. </span>
          <span className="text-muted">
            What you see are the defaults. Yours may be different. Open this screen again to retry.
          </span>
        </p>
      ) : null}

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
          onSave={(shortcut, replacedActionId) =>
            assign(editing.id, shortcut, replacedActionId !== undefined)
          }
          failureMessage={failureMessage}
        />
      ) : null}

      <ConfirmDialog
        open={confirmingReset}
        onOpenChange={setConfirmingReset}
        title="Reset all shortcuts?"
        description="Every shortcut goes back to its default, and shortcuts for single overlays are removed."
        confirmLabel="Reset"
        onConfirm={() => {
          resetAll().then(
            () => showToast({ title: "Shortcuts reset to defaults" }),
            (error: unknown) =>
              showToast({
                tone: "error",
                title: "Shortcuts not reset",
                description: failureMessage(error),
              }),
          );
        }}
      />
    </>
  );
}
