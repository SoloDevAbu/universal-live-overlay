import { RefreshCw, ScanEye, ShieldAlert, TriangleAlert, Unplug } from "lucide-react";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { useNavigate, useSearchParams } from "react-router";
import { Button, EmptyState, PageHeader, SegmentedControl } from "@/components/ui";
import { ProNotice } from "@/features/license/ProLink";
import {
  SOURCE_KIND_ICONS,
  SOURCE_KIND_LABELS,
  type SourceKind,
} from "@/features/overlays/presentation";
import { ScreenRecordingGuide } from "@/features/permission/ScreenRecordingGuide";
import type { CaptureTarget } from "@/ipc/bindings/CaptureTarget";
import type { Rect } from "@/ipc/bindings/Rect";
import type { Size } from "@/ipc/bindings/Size";
import type { SourceList as Sources } from "@/ipc/commands";
import { cn } from "@/lib/cn";
import { describeError, errorCode } from "@/lib/errors";
import { useAppInfoStore } from "@/stores/appInfo";
import { useCaptureStore } from "@/stores/capture";
import { useIncludes, useMaxOverlays } from "@/stores/license";
import { fitOverlayName, useOverlayList, useOverlaysStore } from "@/stores/overlays";
import { showToast } from "@/stores/toasts";
import { DrawCropLayer } from "./DrawCropLayer";
import { useNativePreview } from "./useNativePreview";

const SOURCE_OPTIONS: ReadonlyArray<{ value: SourceKind; label: string }> = [
  { value: "window", label: SOURCE_KIND_LABELS.window },
  { value: "region", label: SOURCE_KIND_LABELS.region },
  { value: "monitor", label: SOURCE_KIND_LABELS.monitor },
];

const LIST_TITLES: Record<SourceKind, string> = {
  window: "Open windows",
  region: "Monitor to select on",
  monitor: "Monitors",
};

const EMPTY_TEXT: Record<SourceKind, { title: string; description: string }> = {
  window: {
    title: "No windows to show",
    description: "Open the window you want to capture, then refresh the list.",
  },
  region: {
    title: "No monitors to show",
    description: "Pick a monitor here, then set the region to capture on it.",
  },
  monitor: {
    title: "No monitors to show",
    description: "Connected displays are listed here.",
  },
};

/** The smallest crop side the fields accept, in source pixels. */
const MIN_CROP_SIDE = 16;

function parseSourceKind(value: string | null): SourceKind {
  return value === "region" || value === "monitor" ? value : "window";
}

/** One row of the list: a window or a monitor, with what the screens need to show and capture it. */
interface SourceRow {
  target: CaptureTarget;
  label: string;
  detail: string;
  /** Name given to an overlay made from it. */
  overlayName: string;
  size: Size;
  minimized: boolean;
}

function rowsOf(sources: Sources, kind: SourceKind): SourceRow[] {
  if (kind === "window") {
    return sources.windows.map((window) => {
      const title = window.title.trim();
      const label = title || window.appName.trim() || "Untitled window";
      return {
        target: { kind: "window", id: window.id },
        label,
        detail: [title ? window.appName.trim() : "", window.minimized ? "Minimized" : ""]
          .filter(Boolean)
          .join(" · "),
        overlayName: label,
        size: { width: window.bounds.width, height: window.bounds.height },
        minimized: window.minimized,
      };
    });
  }
  return sources.monitors.map((monitor) => {
    const { width, height } = monitor.bounds;
    return {
      target: { kind: "monitor", id: monitor.id },
      label: monitor.name,
      detail: [
        `${width} × ${height}`,
        monitor.primary ? "main" : "",
        monitor.scalePercent === 100 ? "" : `${monitor.scalePercent}% scaling`,
      ]
        .filter(Boolean)
        .join(", "),
      overlayName: kind === "region" ? `${monitor.name} region` : monitor.name,
      size: { width, height },
      minimized: false,
    };
  });
}

/** The crop moved and shrunk as little as needed to lie inside the source. */
export function fitCrop(crop: Rect, source: Size): Rect {
  const width = Math.min(Math.max(crop.width, MIN_CROP_SIDE), Math.max(source.width, 1));
  const height = Math.min(Math.max(crop.height, MIN_CROP_SIDE), Math.max(source.height, 1));
  return {
    x: Math.min(Math.max(crop.x, 0), Math.max(source.width - width, 0)),
    y: Math.min(Math.max(crop.y, 0), Math.max(source.height - height, 0)),
    width,
    height,
  };
}

const DEFAULT_CROP: Rect = { x: 0, y: 0, width: 1280, height: 720 };

export function CaptureScreen() {
  const [searchParams, setSearchParams] = useSearchParams();
  const kind = parseSourceKind(searchParams.get("source"));
  const [selectedId, setSelectedId] = useState<number>();
  const [crop, setCrop] = useState<Rect>(DEFAULT_CROP);
  const [cropEnabled, setCropEnabled] = useState(false);
  // Whether the preview shows the whole source, to draw the rectangle on it.
  const [drawing, setDrawing] = useState(false);
  const [creating, setCreating] = useState(false);
  const navigate = useNavigate();
  const previewBoxRef = useRef<HTMLDivElement>(null);

  const appInfo = useAppInfoStore((store) => store.state);
  const sources = useCaptureStore((store) => store.sources);
  const sourcesState = useCaptureStore((store) => store.sourcesState);
  const refreshSources = useCaptureStore((store) => store.refreshSources);
  const previewOverlay = useOverlaysStore((store) =>
    store.overlays.find((overlay) => overlay.id === store.previewId),
  );

  const maxOverlays = useMaxOverlays();
  const monitorIncluded = useIncludes("monitorCapture");
  const overlayCount = useOverlayList().length;

  const unsupported = appInfo.status === "ready" && !appInfo.info.captureSupported;
  const platform = appInfo.status === "ready" ? appInfo.info.platform : undefined;

  // No event says when a window opens or closes, so the list is read each time the screen opens.
  useEffect(() => {
    if (!unsupported) void refreshSources();
  }, [refreshSources, unsupported]);

  // What the user's version does not include is said here, before they choose anything.
  const limitReached = maxOverlays !== null && overlayCount >= maxOverlays;
  const rows = useMemo(() => rowsOf(sources, kind), [sources, kind]);
  const selected = rows.find((row) => row.target.id === selectedId);
  const usesCrop = kind === "region" || cropEnabled;
  // The preview overlay of the row that is chosen now (it can still be the last choice's for a moment).
  const selectedPreview =
    selected &&
    previewOverlay?.config.source.target.kind === selected.target.kind &&
    previewOverlay.config.source.target.id === selected.target.id
      ? previewOverlay
      : undefined;
  const sourceLost = selectedPreview?.state === "sourceLost";
  // The engine knows the exact size once the preview runs; the list's size is close enough before.
  const sourceSize = selectedPreview?.sourceSize ?? selected?.size;
  const effectiveCrop = selected && sourceSize && usesCrop ? fitCrop(crop, sourceSize) : null;
  // The engine's rule: a region as large as its monitor is the whole monitor.
  const coversMonitor =
    kind !== "window" &&
    effectiveCrop !== null &&
    sourceSize !== undefined &&
    effectiveCrop.width >= sourceSize.width &&
    effectiveCrop.height >= sourceSize.height;
  const wholeMonitor = (kind === "monitor" && !cropEnabled) || coversMonitor;
  const locked = limitReached || (wholeMonitor && !monitorIncluded);

  const draws = drawing && effectiveCrop !== null;
  const preview = useNativePreview(
    previewBoxRef,
    selected && sourceSize && !sourceLost
      ? {
          target: selected.target,
          crop: draws ? null : effectiveCrop,
          sourceSize,
          seeThrough: draws,
        }
      : undefined,
  );
  const stopDrawing = useCallback(() => setDrawing(false), []);

  // The chosen window was closed, or its display unplugged, while it was being previewed.
  useEffect(() => {
    if (!sourceLost) return;
    setSelectedId(undefined);
    showToast({
      tone: "error",
      title: "That source is no longer available",
      description: "Choose another one from the list.",
    });
    void refreshSources();
  }, [sourceLost, refreshSources]);

  // Emergency recovery closed the preview. It stays away until a source is chosen again.
  const previewClosed = preview.status === "closed";
  useEffect(() => {
    if (previewClosed) setSelectedId(undefined);
  }, [previewClosed]);

  if (unsupported) {
    return (
      <>
        <PageHeader title="New capture" />
        <EmptyState
          icon={<Unplug />}
          title="Screen capture is not available on this system"
          description="Capturing needs Windows 10 version 22H2 or later, or macOS 14 or later."
        />
      </>
    );
  }

  async function createFromSelection(row: SourceRow) {
    setCreating(true);
    try {
      await useOverlaysStore.getState().create({
        target: row.target,
        ...(effectiveCrop ? { crop: effectiveCrop } : {}),
        name: fitOverlayName(row.overlayName),
      });
      showToast({ tone: "success", title: "Overlay created" });
      navigate("/overlays");
    } catch (error) {
      setCreating(false);
      showToast({
        tone: "error",
        title: "The overlay could not be created",
        description: describeError(error),
      });
      // The list was out of date, or the permission is missing: show what is true now.
      const code = errorCode(error);
      if (code === "sourceUnavailable" || code === "permissionDenied") {
        setSelectedId(undefined);
        void refreshSources();
      }
    }
  }

  const listError = sourcesState.status === "error" ? sourcesState : undefined;

  return (
    <>
      <PageHeader
        title="New capture"
        description="Choose what to show in the overlay. Nothing is recorded or saved."
        actions={
          <Button
            variant="primary"
            disabled={!selected || creating || locked}
            onClick={() => selected && void createFromSelection(selected)}
          >
            Create overlay
          </Button>
        }
      />

      <SegmentedControl
        label="What to capture"
        value={kind}
        options={SOURCE_OPTIONS}
        onValueChange={(next) => {
          setSelectedId(undefined);
          setDrawing(false);
          setSearchParams({ source: next }, { replace: true });
        }}
        className="mb-5"
      />

      {limitReached ? (
        <ProNotice>
          {maxOverlays === 0
            ? "Enter your license key to create overlays."
            : maxOverlays === 1
              ? "The free version has one overlay at a time. Remove the one you have to make another, or unlock Pro for as many as you like."
              : `The free version has up to ${maxOverlays} overlays at a time. Remove one to make another, or unlock Pro for as many as you like.`}
        </ProNotice>
      ) : locked ? (
        <ProNotice>
          {coversMonitor
            ? "Showing a whole monitor is part of Pro, and this region covers all of it. Make the region smaller to use it in the free version."
            : "Showing a whole monitor is part of Pro. In the free version, choose Screen region to show a part of it."}
        </ProNotice>
      ) : null}

      {listError?.code === "permissionDenied" ? (
        <PermissionNeeded />
      ) : listError ? (
        <EmptyState
          tone="error"
          icon={<TriangleAlert />}
          title="The windows and displays could not be listed"
          description={listError.message}
          action={<Button onClick={() => void refreshSources()}>Try again</Button>}
        />
      ) : (
        <div className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-5">
          <div>
            <SourceList
              title={LIST_TITLES[kind]}
              empty={EMPTY_TEXT[kind]}
              rows={rows}
              loading={sourcesState.status !== "ready"}
              selectedId={selected?.target.id}
              onSelect={(id) => {
                setSelectedId(id);
                if (kind === "region") setDrawing(true);
              }}
              onRefresh={() => void refreshSources()}
            />
            {kind !== "window" && platform === "windows" ? (
              <p className="mt-3 text-muted text-xs">
                On Windows 10, and on Windows 11 before version 24H2, an overlay of a monitor keeps
                redrawing even when the screen is still, so it uses more power than an overlay of a
                window.
              </p>
            ) : null}
          </div>
          <div>
            <h2 className="mb-2.5 font-semibold text-sm">Preview</h2>
            <div
              ref={previewBoxRef}
              className="relative flex aspect-video items-center justify-center rounded-xl border border-border bg-surface-sunken text-center text-muted text-sm"
              data-testid="capture-preview"
            >
              <PreviewText
                selected={selected}
                status={preview.status}
                message={preview.status === "error" ? preview.message : undefined}
              />
              {draws && sourceSize && preview.status === "live" ? (
                <DrawCropLayer
                  boxRef={previewBoxRef}
                  sourceSize={sourceSize}
                  crop={effectiveCrop}
                  onDraw={(drawn) => {
                    setCrop(fitCrop(drawn, sourceSize));
                    setDrawing(false);
                  }}
                  onCancel={stopDrawing}
                />
              ) : null}
            </div>
            {selected?.minimized ? (
              <p className="mt-2 text-muted text-xs">
                This window is minimized. It may stay blank until it is shown again.
              </p>
            ) : null}
            <CropFields
              mode={kind}
              enabled={usesCrop}
              disabled={!selected}
              onEnabledChange={(enabled) => {
                setCropEnabled(enabled);
                setDrawing(enabled);
              }}
              canDraw={preview.status === "live"}
              drawing={draws}
              onDrawingChange={setDrawing}
              crop={effectiveCrop ?? (sourceSize ? fitCrop(crop, sourceSize) : crop)}
              sourceSize={sourceSize}
              onCropChange={(typed) => {
                setCrop(typed);
                setDrawing(false);
              }}
            />
          </div>
        </div>
      )}
    </>
  );
}

interface PreviewTextProps {
  selected: SourceRow | undefined;
  status: "off" | "starting" | "noRoom" | "live" | "closed" | "error";
  message: string | undefined;
}

/**
 * What the preview box says. While the preview runs, the live picture is a
 * native window lying over this box, so the text is what shows when it is not.
 */
function PreviewText({ selected, status, message }: PreviewTextProps) {
  if (!selected) {
    return (
      <p className="flex flex-col items-center gap-2">
        <ScanEye className="size-6" aria-hidden="true" />
        Select a source to preview it.
      </p>
    );
  }
  if (status === "error") {
    return (
      <p role="alert" className="max-w-xs px-4">
        {message}
      </p>
    );
  }
  if (status === "noRoom") {
    return <p className="max-w-xs px-4">The preview shows when this area is fully in view.</p>;
  }
  return (
    <p role="status" className="max-w-xs px-4">
      {status === "live" ? "Live preview of " : "Starting the preview of "}
      <span className="font-medium text-text">{selected.label}</span>
      {status === "live" ? "." : "…"}
    </p>
  );
}

/** Shown in place of the list while the system has not allowed screen capture (macOS). */
function PermissionNeeded() {
  const refreshSources = useCaptureStore((store) => store.refreshSources);
  return (
    <div className="mx-auto max-w-xl rounded-xl border border-border border-dashed px-6 py-8">
      <h2 className="flex items-center gap-2 font-medium">
        <ShieldAlert className="size-5 text-muted" aria-hidden="true" />
        Allow screen recording to continue
      </h2>
      <p className="mt-1 mb-4 text-muted text-sm">
        The system needs your permission before the app can show your windows and displays.
        Everything stays on this computer: nothing is recorded, saved or sent anywhere.
      </p>
      <ScreenRecordingGuide onCheck={refreshSources} />
    </div>
  );
}

interface SourceListProps {
  title: string;
  empty: { title: string; description: string };
  rows: SourceRow[];
  loading: boolean;
  selectedId: number | undefined;
  onSelect: (id: number) => void;
  onRefresh: () => void;
}

/** A single-choice list. Arrow keys move the choice, as in a radio group. */
function SourceList({
  title,
  empty,
  rows,
  loading,
  selectedId,
  onSelect,
  onRefresh,
}: SourceListProps) {
  const headingId = useId();

  function onKeyDown(event: React.KeyboardEvent, index: number) {
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    if (step === 0) return;
    event.preventDefault();
    const nextIndex = (index + step + rows.length) % rows.length;
    const next = rows[nextIndex];
    if (!next) return;
    onSelect(next.target.id);
    const buttons =
      event.currentTarget.parentElement?.querySelectorAll<HTMLElement>('[role="radio"]');
    buttons?.[nextIndex]?.focus();
  }

  return (
    <div>
      <div className="mb-2.5 flex items-center justify-between gap-2">
        <h2 id={headingId} className="font-semibold text-sm">
          {title}
        </h2>
        <Button variant="ghost" size="sm" disabled={loading} onClick={onRefresh}>
          <RefreshCw className={cn(loading && "animate-spin")} aria-hidden="true" />
          Refresh
        </Button>
      </div>
      {rows.length === 0 ? (
        loading ? (
          <p role="status" className="px-1 py-6 text-center text-muted text-sm">
            Looking for windows and displays…
          </p>
        ) : (
          <EmptyState title={empty.title} description={empty.description} />
        )
      ) : (
        <div role="radiogroup" aria-labelledby={headingId} className="flex flex-col gap-1.5">
          {rows.map((row, index) => {
            const Icon = SOURCE_KIND_ICONS[row.target.kind];
            const checked = row.target.id === selectedId;
            // One tab stop for the group: the chosen row, or the first when nothing is chosen.
            const tabbable = checked || (selectedId === undefined && index === 0);
            return (
              // biome-ignore lint/a11y/useSemanticElements: rows hold two lines and an icon, which a native radio cannot
              <button
                key={row.target.id}
                type="button"
                role="radio"
                aria-checked={checked}
                tabIndex={tabbable ? 0 : -1}
                onClick={() => onSelect(row.target.id)}
                onKeyDown={(event) => onKeyDown(event, index)}
                className={cn(
                  "flex items-center gap-3 rounded-lg border px-3 py-2.5 text-left transition-colors",
                  checked
                    ? "border-accent bg-accent-soft"
                    : "border-border bg-surface hover:bg-surface-hover",
                )}
              >
                <Icon className="size-4 shrink-0 text-muted" aria-hidden="true" />
                <span className="min-w-0">
                  <span className="block truncate font-medium">{row.label}</span>
                  {row.detail ? (
                    <span className="block truncate text-muted text-xs">{row.detail}</span>
                  ) : null}
                </span>
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

interface CropFieldsProps {
  mode: SourceKind;
  enabled: boolean;
  disabled: boolean;
  onEnabledChange: (enabled: boolean) => void;
  /** Whether there is a preview to draw on. */
  canDraw: boolean;
  drawing: boolean;
  onDrawingChange: (drawing: boolean) => void;
  crop: Rect;
  sourceSize: Size | undefined;
  onCropChange: (crop: Rect) => void;
}

const CROP_FIELDS: ReadonlyArray<{ key: keyof Rect; label: string; min: number }> = [
  { key: "x", label: "Left", min: 0 },
  { key: "y", label: "Top", min: 0 },
  { key: "width", label: "Width", min: MIN_CROP_SIDE },
  { key: "height", label: "Height", min: MIN_CROP_SIDE },
];

/** Exact numbers for the captured rectangle, in pixels of the source. */
function CropFields({
  mode,
  enabled,
  disabled,
  onEnabledChange,
  canDraw,
  drawing,
  onDrawingChange,
  crop,
  sourceSize,
  onCropChange,
}: CropFieldsProps) {
  const id = useId();
  const isRegion = mode === "region";
  return (
    <fieldset className="mt-4" disabled={disabled}>
      <legend className="mb-2 font-semibold text-sm">
        {isRegion ? "Region" : "Crop"}
        <span className="ml-1.5 font-normal text-muted text-xs">
          pixels
          {sourceSize && !disabled ? ` of ${sourceSize.width} × ${sourceSize.height}` : ""}
        </span>
      </legend>
      {isRegion ? null : (
        <label className="mb-2.5 flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            className="size-4 accent-(--ulo-accent)"
            checked={enabled}
            onChange={(event) => onEnabledChange(event.target.checked)}
          />
          Capture only part of it
        </label>
      )}
      {enabled && canDraw ? (
        <div className="mb-2.5 flex items-center gap-3">
          <Button size="sm" onClick={() => onDrawingChange(!drawing)}>
            {drawing ? "Stop drawing" : "Draw on the preview"}
          </Button>
          <p role="status" className="text-muted text-xs">
            {drawing
              ? "Drag on the preview over the part you want."
              : "Or type exact numbers below."}
          </p>
        </div>
      ) : null}
      <div className="grid grid-cols-4 gap-2.5">
        {CROP_FIELDS.map(({ key, label, min }) => (
          <CropInput
            key={key}
            id={`${id}-${key}`}
            label={label}
            min={min}
            disabled={!enabled}
            value={crop[key]}
            onChange={(value) => onCropChange({ ...crop, [key]: value })}
          />
        ))}
      </div>
    </fieldset>
  );
}

interface CropInputProps {
  id: string;
  label: string;
  min: number;
  disabled: boolean;
  value: number;
  onChange: (value: number) => void;
}

/**
 * A whole-number field. What is typed is kept as text while the field has
 * focus, so it can be emptied and retyped; on leaving, the field shows the
 * value that is really used, which is kept inside the source.
 */
function CropInput({ id, label, min, disabled, value, onChange }: CropInputProps) {
  const [draft, setDraft] = useState<string>();
  return (
    <div>
      <label htmlFor={id} className="mb-1 block text-muted text-xs">
        {label}
      </label>
      <input
        id={id}
        type="number"
        inputMode="numeric"
        min={min}
        step={1}
        disabled={disabled}
        value={draft ?? value}
        onChange={(event) => {
          setDraft(event.target.value);
          const typed = event.target.valueAsNumber;
          if (Number.isFinite(typed)) onChange(Math.max(0, Math.round(typed)));
        }}
        onBlur={() => setDraft(undefined)}
        className="h-8 w-full cursor-text rounded-md border border-control bg-surface px-2 text-sm disabled:opacity-50"
      />
    </div>
  );
}
