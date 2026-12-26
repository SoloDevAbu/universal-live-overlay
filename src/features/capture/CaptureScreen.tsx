import { ScanEye, Unplug } from "lucide-react";
import { useId, useState } from "react";
import { useNavigate, useSearchParams } from "react-router";
import { Button, EmptyState, PageHeader, SegmentedControl } from "@/components/ui";
import { SOURCE_KIND_ICONS } from "@/features/overlays/presentation";
import type { Overlay, SourceKind } from "@/ipc/models";
import { cn } from "@/lib/cn";
import { useAppInfoStore } from "@/stores/appInfo";
import { useOverlaysStore } from "@/stores/overlays";
import { useSettingsStore } from "@/stores/settings";
import { type CaptureSource, useSourcesStore } from "@/stores/sources";
import { showToast } from "@/stores/toasts";

const SOURCE_OPTIONS: ReadonlyArray<{ value: SourceKind; label: string }> = [
  { value: "window", label: "Window" },
  { value: "region", label: "Screen region" },
  { value: "monitor", label: "Monitor" },
];

const LIST_TITLES: Record<SourceKind, string> = {
  window: "Open windows",
  region: "Monitor to select on",
  monitor: "Monitors",
};

const EMPTY_TEXT: Record<SourceKind, { title: string; description: string }> = {
  window: {
    title: "No windows to show",
    description: "Windows you can capture are listed here. Minimized windows may not appear.",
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

function parseSourceKind(value: string | null): SourceKind {
  return value === "region" || value === "monitor" ? value : "window";
}

interface Crop {
  x: number;
  y: number;
  width: number;
  height: number;
}

const DEFAULT_CROP: Crop = { x: 0, y: 0, width: 1280, height: 720 };

export function CaptureScreen() {
  const [searchParams, setSearchParams] = useSearchParams();
  const kind = parseSourceKind(searchParams.get("source"));
  const [selectedId, setSelectedId] = useState<string>();
  const [crop, setCrop] = useState<Crop>(DEFAULT_CROP);
  const [cropEnabled, setCropEnabled] = useState(false);
  const navigate = useNavigate();

  const appInfo = useAppInfoStore((store) => store.state);
  const allSources = useSourcesStore((store) => store.sources);
  const defaultRefreshRate = useSettingsStore((store) => store.settings.defaultRefreshRate);

  // A region is drawn on a monitor, so that mode lists monitors too.
  const listedKind = kind === "window" ? "window" : "monitor";
  const sources = allSources.filter((source) => source.kind === listedKind);
  const selected = sources.find((source) => source.id === selectedId);
  const usesCrop = kind === "region" || cropEnabled;

  if (appInfo.status === "ready" && !appInfo.info.captureSupported) {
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

  function createOverlay(source: CaptureSource) {
    const overlay: Overlay = {
      id: crypto.randomUUID(),
      name: source.label,
      sourceKind: kind,
      sourceLabel: usesCrop ? `${source.label}, ${crop.width} × ${crop.height}` : source.label,
      state: "live",
      opacity: 100,
      clickThrough: false,
      alwaysOnTop: true,
      refreshRate: defaultRefreshRate,
    };
    const { overlays, replaceAll } = useOverlaysStore.getState();
    replaceAll([...overlays, overlay]);
    showToast({ tone: "success", title: "Overlay created" });
    navigate("/overlays");
  }

  return (
    <>
      <PageHeader
        title="New capture"
        description="Choose what to show in the overlay. Nothing is recorded or saved."
        actions={
          <Button
            variant="primary"
            disabled={!selected}
            onClick={() => selected && createOverlay(selected)}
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
          setSearchParams({ source: next }, { replace: true });
        }}
        className="mb-5"
      />

      <div className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-5">
        <SourceList
          title={LIST_TITLES[kind]}
          empty={EMPTY_TEXT[kind]}
          sources={sources}
          selectedId={selected?.id}
          onSelect={setSelectedId}
        />
        <div>
          <h2 className="mb-2.5 font-semibold text-sm">Preview</h2>
          <div
            className="flex aspect-video items-center justify-center rounded-xl border border-border bg-surface-sunken text-center text-muted text-sm"
            data-testid="capture-preview"
          >
            {selected ? (
              <p className="max-w-xs px-4">
                A live preview of <span className="font-medium text-text">{selected.label}</span>{" "}
                appears here.
              </p>
            ) : (
              <p className="flex flex-col items-center gap-2">
                <ScanEye className="size-6" aria-hidden="true" />
                Select a source to preview it.
              </p>
            )}
          </div>
          <CropFields
            mode={kind}
            enabled={usesCrop}
            disabled={!selected}
            onEnabledChange={setCropEnabled}
            crop={crop}
            onCropChange={setCrop}
          />
        </div>
      </div>
    </>
  );
}

interface SourceListProps {
  title: string;
  empty: { title: string; description: string };
  sources: CaptureSource[];
  selectedId: string | undefined;
  onSelect: (id: string) => void;
}

/** A single-choice list. Arrow keys move the choice, as in a radio group. */
function SourceList({ title, empty, sources, selectedId, onSelect }: SourceListProps) {
  const headingId = useId();

  function onKeyDown(event: React.KeyboardEvent, index: number) {
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    if (step === 0) return;
    event.preventDefault();
    const next = sources[(index + step + sources.length) % sources.length];
    if (!next) return;
    onSelect(next.id);
    const buttons =
      event.currentTarget.parentElement?.querySelectorAll<HTMLElement>('[role="radio"]');
    buttons?.[sources.indexOf(next)]?.focus();
  }

  return (
    <div>
      <h2 id={headingId} className="mb-2.5 font-semibold text-sm">
        {title}
      </h2>
      {sources.length === 0 ? (
        <EmptyState title={empty.title} description={empty.description} />
      ) : (
        <div role="radiogroup" aria-labelledby={headingId} className="flex flex-col gap-1.5">
          {sources.map((source, index) => {
            const Icon = SOURCE_KIND_ICONS[source.kind];
            const checked = source.id === selectedId;
            // One tab stop for the group: the chosen row, or the first when nothing is chosen.
            const tabbable = checked || (selectedId === undefined && index === 0);
            return (
              // biome-ignore lint/a11y/useSemanticElements: rows hold two lines and an icon, which a native radio cannot
              <button
                key={source.id}
                type="button"
                role="radio"
                aria-checked={checked}
                tabIndex={tabbable ? 0 : -1}
                onClick={() => onSelect(source.id)}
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
                  <span className="block truncate font-medium">{source.label}</span>
                  <span className="block truncate text-muted text-xs">{source.detail}</span>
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
  crop: Crop;
  onCropChange: (crop: Crop) => void;
}

const CROP_FIELDS: ReadonlyArray<{ key: keyof Crop; label: string; min: number }> = [
  { key: "x", label: "Left", min: 0 },
  { key: "y", label: "Top", min: 0 },
  { key: "width", label: "Width", min: 16 },
  { key: "height", label: "Height", min: 16 },
];

/** Exact numbers for the captured rectangle, in pixels of the source. */
function CropFields({
  mode,
  enabled,
  disabled,
  onEnabledChange,
  crop,
  onCropChange,
}: CropFieldsProps) {
  const id = useId();
  const isRegion = mode === "region";
  return (
    <fieldset className="mt-4" disabled={disabled}>
      <legend className="mb-2 font-semibold text-sm">
        {isRegion ? "Region" : "Crop"}
        <span className="ml-1.5 font-normal text-muted text-xs">pixels</span>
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
 * focus, so it can be emptied and retyped; the minimum is applied on leaving.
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
        onBlur={() => {
          setDraft(undefined);
          if (value < min) onChange(min);
        }}
        className="h-8 w-full cursor-text rounded-md border border-border-strong bg-surface px-2 text-sm disabled:opacity-50"
      />
    </div>
  );
}
