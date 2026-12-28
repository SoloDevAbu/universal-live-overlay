import { Copy, Eye, EyeOff, Layers, Play, Snowflake, Trash2, TriangleAlert } from "lucide-react";
import { Tabs } from "radix-ui";
import { useCallback, useEffect, useRef, useState } from "react";
import { Link } from "react-router";
import {
  Button,
  ConfirmDialog,
  EmptyState,
  PageHeader,
  Select,
  SettingRow,
  Switch,
  TextField,
} from "@/components/ui";
import { ProSettingRow } from "@/features/license/ProSettingRow";
import type { OverlayId, OverlayInfo, OverlayPatch } from "@/ipc/commands";
import { cn } from "@/lib/cn";
import { describeError, errorCode } from "@/lib/errors";
import { useAppInfoStore } from "@/stores/appInfo";
import { useCaptureStore } from "@/stores/capture";
import { OVERLAY_NAME_MAX_LENGTH, useOverlayList, useOverlaysStore } from "@/stores/overlays";
import { showToast } from "@/stores/toasts";
import { DetailRows } from "./DetailRows";
import { InteractiveSetting } from "./InteractiveSetting";
import { LiveSlider } from "./LiveSlider";
import { LookSettings } from "./LookSettings";
import { PrivacyMode } from "./PrivacyMode";
import {
  lostReasonText,
  OverlayStateBadge,
  REFRESH_RATE_OPTIONS,
  SOURCE_KIND_ICONS,
  SOURCE_KIND_LABELS,
  sourceKindOf,
  sourceText,
  WINDOWS_EXCLUSION_NOTE,
} from "./presentation";
import { ReconnectDialog } from "./ReconnectDialog";

const MIN_OPACITY = 10;

export function OverlaysScreen() {
  const overlays = useOverlayList();
  const [chosenId, setChosenId] = useState<OverlayId>();
  // The chosen overlay can disappear (removed here, or closed elsewhere): fall back to the first.
  const selected = overlays.find((overlay) => overlay.id === chosenId) ?? overlays[0];
  const tabListRef = useRef<HTMLDivElement>(null);
  const focusAfterSelect = useRef<OverlayId>(undefined);
  const selectedId = selected?.id;

  useEffect(() => {
    void useCaptureStore.getState().loadStatus();
  }, []);

  // Selecting a new overlay replaces the details panel, and with it the button
  // that was pressed. Focus goes to the new overlay's tab so it is not lost.
  useEffect(() => {
    if (selectedId === undefined || focusAfterSelect.current !== selectedId) return;
    focusAfterSelect.current = undefined;
    tabListRef.current?.querySelector<HTMLElement>(`[data-overlay-id="${selectedId}"]`)?.focus();
  }, [selectedId]);

  function selectAndFocus(id: OverlayId) {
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
      <PrivacyMode />
      <Tabs.Root
        orientation="vertical"
        value={String(selected.id)}
        onValueChange={(value) => setChosenId(Number(value))}
        className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] items-start gap-5"
      >
        <Tabs.List ref={tabListRef} aria-label="Overlays" className="flex flex-col gap-1.5">
          {overlays.map((overlay) => {
            const kind = sourceKindOf(overlay.config);
            const Icon = SOURCE_KIND_ICONS[kind];
            return (
              <Tabs.Trigger
                key={overlay.id}
                value={String(overlay.id)}
                data-overlay-id={overlay.id}
                className={cn(
                  "flex items-center gap-3 rounded-lg border border-border bg-surface px-3 py-2.5 text-left transition-colors",
                  "hover:bg-surface-hover data-[state=active]:border-accent data-[state=active]:bg-accent-soft",
                )}
              >
                <Icon className="size-4 shrink-0 text-muted" aria-hidden="true" />
                <span className="min-w-0 flex-1">
                  <span className="block truncate font-medium">{overlay.config.name}</span>
                  <span className="block truncate text-muted text-xs">
                    {SOURCE_KIND_LABELS[kind]}
                  </span>
                </span>
                <OverlayStateBadge state={overlay.state} />
              </Tabs.Trigger>
            );
          })}
        </Tabs.List>
        <Tabs.Content value={String(selected.id)} className="rounded-xl border border-border p-4">
          <OverlayDetails key={selected.id} overlay={selected} onSelect={selectAndFocus} />
        </Tabs.Content>
      </Tabs.Root>
    </>
  );
}

interface OverlayDetailsProps {
  overlay: OverlayInfo;
  onSelect: (id: OverlayId) => void;
}

function OverlayDetails({ overlay, onSelect }: OverlayDetailsProps) {
  const update = useOverlaysStore((store) => store.update);
  const reconnectTo = useOverlaysStore((store) => store.reconnect);
  const duplicate = useOverlaysStore((store) => store.duplicate);
  const remove = useOverlaysStore((store) => store.remove);
  const capabilities = useCaptureStore((store) => store.status?.capabilities);
  const platform = useAppInfoStore((store) =>
    store.state.status === "ready" ? store.state.info.platform : undefined,
  );
  const { config } = overlay;
  const [name, setName] = useState(config.name);
  const [confirmingRemove, setConfirmingRemove] = useState(false);
  const [choosingSource, setChoosingSource] = useState(false);
  const [busy, setBusy] = useState(false);

  const sourceLost = overlay.state === "sourceLost";
  const hidden = !config.visible;
  const nameError = name.trim() === "" ? "Enter a name." : undefined;
  const kind = sourceKindOf(config);

  const change = (patch: OverlayPatch) => void update(overlay.id, patch);

  // A name changed somewhere else (another window, a restored layout) shows here too.
  const lastSavedName = useRef(config.name);
  useEffect(() => {
    if (config.name === lastSavedName.current) return;
    lastSavedName.current = config.name;
    setName(config.name);
  }, [config.name]);

  async function commitName() {
    const trimmed = name.trim();
    if (trimmed === "") {
      setName(config.name);
      return;
    }
    setName(trimmed);
    if (trimmed === config.name) return;
    if (!(await update(overlay.id, { name: trimmed }))) setName(config.name);
  }

  const stopChoosing = useCallback(() => setChoosingSource(false), []);

  async function reconnect() {
    setBusy(true);
    try {
      await reconnectTo(overlay.id);
      showToast({ tone: "success", title: "Reconnected" });
    } catch (error) {
      // Not there, or not certain which one it is: that is for the user to say.
      if (errorCode(error) === "sourceUnavailable") setChoosingSource(true);
      else {
        showToast({
          tone: "error",
          title: "The overlay could not be reconnected",
          description: describeError(error),
        });
      }
    }
    setBusy(false);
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
              {lostReasonText(overlay)}{" "}
              {overlay.lostReason === "notRestored"
                ? "The overlay stays off the screen until then."
                : "The overlay keeps its last picture."}{" "}
              {overlay.looksForSource
                ? "It reconnects by itself once its source is back, or choose one now."
                : "Reconnect it when the source is back."}
            </p>
          </div>
          <Button size="sm" disabled={busy} onClick={() => void reconnect()}>
            Reconnect
          </Button>
        </div>
      ) : null}

      <TextField
        label="Name"
        value={name}
        maxLength={OVERLAY_NAME_MAX_LENGTH}
        error={nameError}
        onChange={(event) => setName(event.target.value)}
        onBlur={() => void commitName()}
        onKeyDown={(event) => {
          if (event.key === "Enter") event.currentTarget.blur();
        }}
      />
      <p className="mt-1.5 text-muted text-xs">
        {SOURCE_KIND_LABELS[kind]}: <span data-selectable="">{sourceText(config)}</span>
      </p>

      {overlay.hiddenByPrivacyMode ? (
        <p role="status" className="mt-1.5 text-muted text-xs">
          Hidden by privacy mode. It comes back when you turn privacy mode off.
        </p>
      ) : null}

      <div className="mt-4 flex flex-wrap gap-2">
        <Button
          disabled={(sourceLost && !overlay.frozen) || hidden}
          onClick={() => change({ frozen: !overlay.frozen })}
        >
          {overlay.frozen ? <Play aria-hidden="true" /> : <Snowflake aria-hidden="true" />}
          {overlay.frozen ? "Resume" : "Freeze"}
        </Button>
        <Button onClick={() => change({ visible: hidden })}>
          {hidden ? <Eye aria-hidden="true" /> : <EyeOff aria-hidden="true" />}
          {hidden ? "Show" : "Hide"}
        </Button>
        <Button
          disabled={busy || sourceLost}
          onClick={async () => {
            setBusy(true);
            const id = await duplicate(overlay.id);
            setBusy(false);
            if (id !== undefined) onSelect(id);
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
            <LiveSlider
              label="Opacity"
              min={MIN_OPACITY}
              max={100}
              step={5}
              value={config.opacityPercent}
              unit="%"
              unitName="percent"
              onSend={(opacityPercent) => update(overlay.id, { opacityPercent })}
            />
          )}
        </SettingRow>
        <SettingRow label="Always on top" description="Stays above your other windows.">
          {({ labelId, descriptionId }) => (
            <Switch
              aria-labelledby={labelId}
              aria-describedby={descriptionId}
              checked={config.alwaysOnTop}
              onCheckedChange={(alwaysOnTop) => change({ alwaysOnTop })}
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
              checked={config.clickThrough}
              onCheckedChange={(clickThrough) => change({ clickThrough })}
            />
          )}
        </SettingRow>
        <InteractiveSetting overlay={overlay} change={change} />
        <SettingRow label="Refresh rate" description="Lower rates use less power.">
          {({ labelId }) => (
            <Select
              aria-labelledby={labelId}
              value={config.refreshRate}
              options={REFRESH_RATE_OPTIONS}
              onValueChange={(refreshRate) => change({ refreshRate })}
            />
          )}
        </SettingRow>
        {capabilities?.canHideCursor ? (
          <SettingRow
            label="Show the mouse pointer"
            description="Draws the pointer in the overlay."
          >
            {({ labelId, descriptionId }) => (
              <Switch
                aria-labelledby={labelId}
                aria-describedby={descriptionId}
                checked={config.showCursor}
                onCheckedChange={(showCursor) => change({ showCursor })}
              />
            )}
          </SettingRow>
        ) : null}
        {capabilities?.canExcludeFromCapture ? (
          <SettingRow
            label="Hide from screen sharing"
            description={
              <>
                Keeps this overlay out of recordings and shared screens. Some apps may still capture
                it.
                {platform === "windows" ? ` ${WINDOWS_EXCLUSION_NOTE}` : null}
              </>
            }
          >
            {({ labelId, descriptionId }) => (
              <Switch
                aria-labelledby={labelId}
                aria-describedby={descriptionId}
                checked={config.excludeFromCapture}
                onCheckedChange={(excludeFromCapture) => change({ excludeFromCapture })}
              />
            )}
          </SettingRow>
        ) : null}
        <SettingRow
          label="Show controls on the overlay"
          description="Buttons that appear while the pointer is on it."
        >
          {({ labelId, descriptionId }) => (
            <Switch
              aria-labelledby={labelId}
              aria-describedby={descriptionId}
              checked={config.showControls}
              onCheckedChange={(showControls) => change({ showControls })}
            />
          )}
        </SettingRow>
        <ProSettingRow
          feature="snapping"
          label="Snap"
          description="Lines up with screen edges and other overlays while you drag it."
        >
          {({ labelId, descriptionId }) => (
            <Switch
              aria-labelledby={labelId}
              aria-describedby={descriptionId}
              checked={config.snap}
              onCheckedChange={(snap) => change({ snap })}
            />
          )}
        </ProSettingRow>
      </ul>

      <LookSettings overlay={overlay} />

      <DetailRows title="Privacy">
        <SettingRow
          label="Sensitive"
          description={
            capabilities?.canExcludeFromCapture
              ? "Keeps it out of recordings and shared screens, and hides it while privacy mode is on."
              : "Hides it while privacy mode is on."
          }
        >
          {({ labelId, descriptionId }) => (
            <Switch
              aria-labelledby={labelId}
              aria-describedby={descriptionId}
              checked={config.sensitive}
              onCheckedChange={(sensitive) => change({ sensitive })}
            />
          )}
        </SettingRow>
      </DetailRows>
      {choosingSource ? <ReconnectDialog overlay={overlay} onClose={stopChoosing} /> : null}
      <ConfirmDialog
        open={confirmingRemove}
        onOpenChange={setConfirmingRemove}
        title={`Remove "${config.name}"?`}
        description="The overlay closes. Saved layouts that include it are not changed."
        confirmLabel="Remove"
        onConfirm={() => {
          void remove(overlay.id).then((removed) => {
            if (removed) showToast({ title: "Overlay removed" });
          });
        }}
      />
    </>
  );
}
