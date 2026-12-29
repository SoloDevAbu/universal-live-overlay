import { type KeyboardEvent, useEffect, useState } from "react";
import { Button, Dialog, ShortcutKeys } from "@/components/ui";
import { type Shortcut, shortcutFromEvent } from "@/lib/shortcut";
import { useAgentsStore } from "@/stores/agents";
import {
  EMERGENCY_ACTION_ID,
  findConflict,
  recordShortcuts,
  type ShortcutAction,
} from "@/stores/shortcuts";

export interface ShortcutRecorderDialogProps {
  /** The action whose shortcut is being changed. */
  action: ShortcutAction;
  /** Every action that can hold a shortcut, to name the one a conflict is with. */
  actions: readonly ShortcutAction[];
  bindings: Record<string, Shortcut | null>;
  /**
   * `replacedActionId` is the action that loses this shortcut, if another one
   * had it. The dialog closes when the promise resolves and stays open with
   * the reason when it rejects.
   */
  onSave: (shortcut: Shortcut, replacedActionId: string | undefined) => Promise<void>;
  /** The text to show for a rejected save. */
  failureMessage: (error: unknown) => string;
  onClose: () => void;
}

/**
 * Records a new shortcut by pressing it. While it is open, the app's own
 * global shortcuts do not run, so they can be pressed to move them. Tab and Escape keep their normal
 * meaning inside the dialog, so the keyboard can always leave the field.
 */
export function ShortcutRecorderDialog({
  action,
  actions,
  bindings,
  onSave,
  failureMessage,
  onClose,
}: ShortcutRecorderDialogProps) {
  const [recorded, setRecorded] = useState<Shortcut>();
  const [saving, setSaving] = useState(false);
  /** Why the last save was refused, until other keys are pressed. */
  const [failure, setFailure] = useState<string>();

  // Keys that are already a shortcut of the app do not reach this window;
  // the native side passes them on while the dialog is open.
  // While an agent's question covers it they do their work again, the
  // emergency shortcut above all.
  const covered = useAgentsStore((store) => Boolean(store.status?.question));
  useEffect(() => {
    if (covered) return;
    return recordShortcuts((shortcut) => {
      setRecorded(shortcut);
      setFailure(undefined);
    });
  }, [covered]);

  const conflictId = recorded ? findConflict(bindings, recorded, action.id) : undefined;
  const conflictLabel = actions.find((candidate) => candidate.id === conflictId)?.label;
  // Taking the emergency shortcut away would leave no way out of click-through.
  const blocked = conflictId === EMERGENCY_ACTION_ID;

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "Tab" || event.key === "Escape") return;
    event.preventDefault();
    const shortcut = shortcutFromEvent(event.nativeEvent);
    if (shortcut) {
      setRecorded(shortcut);
      setFailure(undefined);
    }
  }

  async function save() {
    if (!recorded || blocked || saving) return;
    setSaving(true);
    try {
      await onSave(recorded, conflictId);
      onClose();
    } catch (error) {
      // The system or the app refused these keys: stay open for another try.
      setFailure(failureMessage(error));
      setSaving(false);
    }
  }

  let status = "Use at least Ctrl, Alt or the system key with another key.";
  if (failure) {
    status = failure;
  } else if (recorded && blocked) {
    status = "That shortcut belongs to Emergency recovery. Choose another one.";
  } else if (recorded && conflictId) {
    status = conflictLabel
      ? `Already used by "${conflictLabel}". Saving moves it here.`
      : "Already used by another overlay. Saving moves it here.";
  } else if (recorded) {
    status = "Press Save to use this shortcut.";
  }

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title={`Shortcut for ${action.label}`}
      description="Press the keys you want to use."
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="primary"
            disabled={!recorded || blocked || saving}
            onClick={() => void save()}
          >
            Save
          </Button>
        </>
      }
    >
      {/* biome-ignore lint/a11y/useSemanticElements: an <input> would open the on-screen keyboard and accept typed text */}
      <div
        role="textbox"
        tabIndex={0}
        aria-label="New shortcut"
        aria-readonly="true"
        aria-describedby="shortcut-recorder-status"
        onKeyDown={onKeyDown}
        className="flex h-16 items-center justify-center rounded-lg border border-border-strong bg-surface-sunken"
      >
        {recorded ? (
          <ShortcutKeys shortcut={recorded} />
        ) : (
          <span className="text-muted text-sm">Waiting for keys…</span>
        )}
      </div>
      <p
        id="shortcut-recorder-status"
        aria-live="polite"
        className={blocked || failure ? "mt-2 text-danger text-xs" : "mt-2 text-muted text-xs"}
      >
        {status}
      </p>
    </Dialog>
  );
}
