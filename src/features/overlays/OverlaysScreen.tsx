import { Copy, Eye, EyeOff, Layers, Play, Snowflake, Trash2, TriangleAlert } from "lucide-react";
import { Tabs } from "radix-ui";
import { useEffect, useRef, useState } from "react";
import { Link } from "react-router";
import {
  Button,
  ConfirmDialog,
  EmptyState,
  PageHeader,
  Select,
  SettingRow,
  Slider,
  Switch,
  TextField,
} from "@/components/ui";
import { type Overlay, REFRESH_RATE_LABELS, type RefreshRate } from "@/ipc/models";
import { cn } from "@/lib/cn";
import { useOverlaysStore } from "@/stores/overlays";
import { showToast } from "@/stores/toasts";
import { OverlayStateBadge, SOURCE_KIND_ICONS, SOURCE_KIND_LABELS } from "./presentation";

const REFRESH_RATE_OPTIONS = (Object.keys(REFRESH_RATE_LABELS) as RefreshRate[]).map((value) => ({
  value,
  label: REFRESH_RATE_LABELS[value],
}));

export const OVERLAY_NAME_MAX_LENGTH = 60;
const MIN_OPACITY = 10;

export function OverlaysScreen() {
  const overlays = useOverlaysStore((store) => store.overlays);
  const [chosenId, setChosenId] = useState<string>();
  // The chosen overlay can disappear (removed here, or closed elsewhere): fall back to the first.
  const selected = overlays.find((overlay) => overlay.id === chosenId) ?? overlays[0];
  const tabListRef = useRef<HTMLDivElement>(null);
  const focusAfterSelect = useRef<string>(undefined);
  const selectedId = selected?.id;

  // Selecting a new overlay replaces the details panel, and with it the button
  // that was pressed. Focus goes to the new overlay's tab so it is not lost.
  useEffect(() => {
    if (!selectedId || focusAfterSelect.current !== selectedId) return;
    focusAfterSelect.current = undefined;
    tabListRef.current
      ?.querySelector<HTMLElement>(`[data-overlay-id="${CSS.escape(selectedId)}"]`)
      ?.focus();
  }, [selectedId]);

  function selectAndFocus(id: string) {
    focusAfterSelect.current = id;
    setChosenId(id);
  }

  const newCapture = (
    <Button asChild variant="primary">
      <Link to="/capture">New capture</Link>
    </Button>
  );

  if (!selected) {
    return (
      <>
        <PageHeader title="Overlays" />
        <EmptyState
          icon={<Layers />}
          title="No overlays yet"
          description="An overlay is a live, floating copy of a window or a part of your screen."
          action={newCapture}
        />
      </>
    );
  }

  return (
    <>
      <PageHeader
        title="Overlays"
        description="Change how each overlay looks and behaves."
        actions={newCapture}
      />
      <Tabs.Root
        orientation="vertical"
        value={selected.id}
        onValueChange={setChosenId}
        className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] items-start gap-5"
      >
        <Tabs.List ref={tabListRef} aria-label="Overlays" className="flex flex-col gap-1.5">
          {overlays.map((overlay) => {
            const Icon = SOURCE_KIND_ICONS[overlay.sourceKind];
            return (
              <Tabs.Trigger
                key={overlay.id}
                value={overlay.id}
                data-overlay-id={overlay.id}
                className={cn(
                  "flex items-center gap-3 rounded-lg border border-border bg-surface px-3 py-2.5 text-left transition-colors",
                  "hover:bg-surface-hover data-[state=active]:border-accent data-[state=active]:bg-accent-soft",
                )}
              >
                <Icon className="size-4 shrink-0 text-muted" aria-hidden="true" />
                <span className="min-w-0 flex-1">
                  <span className="block truncate font-medium">{overlay.name}</span>
                  <span className="block truncate text-muted text-xs">
                    {SOURCE_KIND_LABELS[overlay.sourceKind]}
                  </span>
                </span>
                <OverlayStateBadge state={overlay.state} />
              </Tabs.Trigger>
            );
          })}
        </Tabs.List>
        <Tabs.Content value={selected.id} className="rounded-xl border border-border p-4">
          <OverlayDetails key={selected.id} overlay={selected} onSelect={selectAndFocus} />
        </Tabs.Content>
      </Tabs.Root>
    </>
  );
}

interface OverlayDetailsProps {
  overlay: Overlay;
  onSelect: (id: string) => void;
}

function OverlayDetails({ overlay, onSelect }: OverlayDetailsProps) {
  const update = useOverlaysStore((store) => store.update);
  const duplicate = useOverlaysStore((store) => store.duplicate);
  const remove = useOverlaysStore((store) => store.remove);
  const [name, setName] = useState(overlay.name);
  const [confirmingRemove, setConfirmingRemove] = useState(false);

  const sourceLost = overlay.state === "sourceLost";
  const frozen = overlay.state === "frozen";
  const hidden = overlay.state === "hidden";
  const nameError = name.trim() === "" ? "Enter a name." : undefined;

  function commitName() {
    const trimmed = name.trim();
    if (trimmed === "") {
      setName(overlay.name);
      return;
    }
    setName(trimmed);
    if (trimmed !== overlay.name) update(overlay.id, { name: trimmed });
  }

  return (
    <>
      {sourceLost ? (
        <div
          role="alert"
          className="mb-4 flex items-start gap-2.5 rounded-lg border border-border bg-surface-raised p-3"
        >
          <TriangleAlert className="mt-0.5 size-4 shrink-0 text-danger" aria-hidden="true" />
          <div className="min-w-0 flex-1">
            <p className="font-medium">The source is no longer available</p>
            <p className="text-muted text-xs">
              The window was closed or the display was disconnected. The overlay reconnects when it
              comes back.
            </p>
          </div>
          <Button asChild size="sm">
            <Link to="/capture">Choose a source</Link>
          </Button>
        </div>
      ) : null}

      <TextField
        label="Name"
        value={name}
        maxLength={OVERLAY_NAME_MAX_LENGTH}
        error={nameError}
        onChange={(event) => setName(event.target.value)}
        onBlur={commitName}
        onKeyDown={(event) => {
          if (event.key === "Enter") event.currentTarget.blur();
        }}
      />
      <p className="mt-1.5 text-muted text-xs">
        {SOURCE_KIND_LABELS[overlay.sourceKind]}:{" "}
        <span data-selectable="">{overlay.sourceLabel}</span>
      </p>

      <div className="mt-4 flex flex-wrap gap-2">
        <Button
          disabled={sourceLost || hidden}
          onClick={() => update(overlay.id, { state: frozen ? "live" : "frozen" })}
        >
          {frozen ? <Play aria-hidden="true" /> : <Snowflake aria-hidden="true" />}
          {frozen ? "Resume" : "Freeze"}
        </Button>
        <Button
          disabled={sourceLost}
          onClick={() => update(overlay.id, { state: hidden ? "live" : "hidden" })}
        >
          {hidden ? <Eye aria-hidden="true" /> : <EyeOff aria-hidden="true" />}
          {hidden ? "Show" : "Hide"}
        </Button>
        <Button
          onClick={() => {
            const id = duplicate(overlay.id);
            if (id) onSelect(id);
          }}
        >
          <Copy aria-hidden="true" />
          Duplicate
        </Button>
        <Button className="ml-auto text-danger" onClick={() => setConfirmingRemove(true)}>
          <Trash2 aria-hidden="true" />
          Remove
        </Button>
      </div>

      <ul className="mt-4 divide-y divide-border rounded-lg border border-border">
        <SettingRow label="Opacity">
          {() => (
            <>
              <Slider
                label="Opacity"
                className="w-40"
                min={MIN_OPACITY}
                max={100}
                step={5}
                value={overlay.opacity}
                valueText={`${overlay.opacity} percent`}
                onValueChange={(opacity) => update(overlay.id, { opacity })}
              />
              <span className="w-10 text-right text-muted text-xs tabular-nums">
                {overlay.opacity}%
              </span>
            </>
          )}
        </SettingRow>
        <SettingRow label="Always on top" description="Stays above your other windows.">
          {({ labelId, descriptionId }) => (
            <Switch
              aria-labelledby={labelId}
              aria-describedby={descriptionId}
              checked={overlay.alwaysOnTop}
              onCheckedChange={(alwaysOnTop) => update(overlay.id, { alwaysOnTop })}
            />
          )}
        </SettingRow>
        <SettingRow
          label="Click-through"
          description="Clicks pass to the window underneath. The emergency shortcut turns this off."
        >
          {({ labelId, descriptionId }) => (
            <Switch
              aria-labelledby={labelId}
              aria-describedby={descriptionId}
              checked={overlay.clickThrough}
              onCheckedChange={(clickThrough) => update(overlay.id, { clickThrough })}
            />
          )}
        </SettingRow>
        <SettingRow label="Refresh rate" description="Lower rates use less power.">
          {({ labelId }) => (
            <Select
              aria-labelledby={labelId}
              value={overlay.refreshRate}
              options={REFRESH_RATE_OPTIONS}
              onValueChange={(refreshRate) => update(overlay.id, { refreshRate })}
            />
          )}
        </SettingRow>
      </ul>

      <ConfirmDialog
        open={confirmingRemove}
        onOpenChange={setConfirmingRemove}
        title={`Remove "${overlay.name}"?`}
        description="The overlay closes. Saved layouts that include it are not changed."
        confirmLabel="Remove"
        onConfirm={() => {
          remove(overlay.id);
          showToast({ title: "Overlay removed" });
        }}
      />
    </>
  );
}
