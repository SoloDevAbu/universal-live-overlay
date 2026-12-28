import { useEffect, useState } from "react";
import {
  Button,
  ConfirmDialog,
  PageHeader,
  Section,
  SegmentedControl,
  Select,
  SettingRow,
  type SettingRowProps,
  Slider,
  Switch,
} from "@/components/ui";
import { ProSettingRow } from "@/features/license/ProSettingRow";
import { REFRESH_RATE_OPTIONS, WINDOWS_EXCLUSION_NOTE } from "@/features/overlays/presentation";
import { ScreenRecordingGuide } from "@/features/permission/ScreenRecordingGuide";
import { UpdateRow } from "@/features/updates/UpdateRow";
import type { Appearance } from "@/ipc/bindings/Appearance";
import type { Feature } from "@/ipc/bindings/Feature";
import { openLicenses, openLogs, type Settings } from "@/ipc/commands";
import { describeError } from "@/lib/errors";
import { useAppInfoStore } from "@/stores/appInfo";
import { useCaptureStore } from "@/stores/capture";
import { useOnboardingStore } from "@/stores/onboarding";
import { DEFAULT_SETTINGS, useSettingsStore } from "@/stores/settings";
import { useStorageStore } from "@/stores/storage";
import { showToast } from "@/stores/toasts";

const APPEARANCE_OPTIONS: ReadonlyArray<{ value: Appearance; label: string }> = [
  { value: "system", label: "System" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

const PLATFORM_NAMES = {
  windows: "Windows",
  macos: "macOS",
  other: "Unsupported system",
} as const;

type BooleanSetting = {
  [K in keyof Settings]: Settings[K] extends boolean ? K : never;
}[keyof Settings];

type NumberSetting = {
  [K in keyof Settings]: Settings[K] extends number ? K : never;
}[keyof Settings];

export function SettingsScreen() {
  const settings = useSettingsStore((store) => store.settings);
  const status = useSettingsStore((store) => store.status);
  const update = useSettingsStore((store) => store.update);
  const reset = useSettingsStore((store) => store.reset);
  const load = useSettingsStore((store) => store.load);
  const platform = useAppInfoStore((store) =>
    store.state.status === "ready" ? store.state.info.platform : undefined,
  );
  const canExclude = useCaptureStore((store) => store.status?.capabilities.canExcludeFromCapture);
  const persistent = useStorageStore((store) => store.status?.persistent ?? true);
  const [confirmingReset, setConfirmingReset] = useState(false);

  useEffect(() => {
    void useCaptureStore.getState().loadStatus();
  }, []);

  /** A plain row, or for a setting that is part of Pro a row that says so. */
  function row(
    key: keyof Settings,
    feature: Feature | undefined,
    label: string,
    description: string,
    control: SettingRowProps["children"],
  ) {
    if (!feature) {
      return (
        <SettingRow label={label} description={description}>
          {control}
        </SettingRow>
      );
    }
    const changed = settings[key] !== DEFAULT_SETTINGS[key];
    return (
      <ProSettingRow
        feature={feature}
        label={label}
        description={description}
        onReset={changed ? () => void update({ [key]: DEFAULT_SETTINGS[key] }) : undefined}
      >
        {control}
      </ProSettingRow>
    );
  }

  function toggleRow(key: BooleanSetting, label: string, description: string, feature?: Feature) {
    return row(key, feature, label, description, ({ labelId, descriptionId }) => (
      <Switch
        aria-labelledby={labelId}
        aria-describedby={descriptionId}
        checked={settings[key]}
        onCheckedChange={(checked) => void update({ [key]: checked })}
      />
    ));
  }

  function sliderRow(
    key: NumberSetting,
    label: string,
    description: string,
    range: { min: number; max: number; step: number; unit: "percent" | "pixels" },
    feature?: Feature,
  ) {
    const value = settings[key];
    return row(key, feature, label, description, () => (
      <>
        <Slider
          label={label}
          className="w-40"
          min={range.min}
          max={range.max}
          step={range.step}
          value={value}
          valueText={`${value} ${range.unit}`}
          onValueChange={(next) => void update({ [key]: next })}
        />
        <span className="w-10 text-right text-muted text-xs tabular-nums">
          {value}
          {range.unit === "percent" ? "%" : " px"}
        </span>
      </>
    ));
  }

  return (
    <>
      <PageHeader title="Settings" />

      {status === "error" ? (
        <div
          role="alert"
          className="mb-6 flex items-center justify-between gap-4 rounded-lg border border-border bg-surface-raised px-3.5 py-2.5 text-sm"
        >
          <p>
            <span className="font-medium">Your saved settings could not be read. </span>
            <span className="text-muted">What you see are the defaults.</span>
          </p>
          <Button size="sm" onClick={() => void load()}>
            Try again
          </Button>
        </div>
      ) : null}

      <Section title="Appearance">
        <Rows>
          <SettingRow
            label="Theme"
            description="System follows your computer's light or dark mode."
          >
            {() => (
              <SegmentedControl
                label="Theme"
                value={settings.appearance}
                options={APPEARANCE_OPTIONS}
                onValueChange={(appearance) => void update({ appearance })}
              />
            )}
          </SettingRow>
        </Rows>
      </Section>

      <Section title="New overlays">
        <Rows>
          <SettingRow
            label="Default refresh rate"
            description="Used for new overlays. Each overlay can have its own."
          >
            {({ labelId }) => (
              <Select
                aria-labelledby={labelId}
                value={settings.defaultRefreshRate}
                options={REFRESH_RATE_OPTIONS}
                onValueChange={(defaultRefreshRate) => void update({ defaultRefreshRate })}
              />
            )}
          </SettingRow>
          {sliderRow("defaultOpacityPercent", "Default opacity", "How solid a new overlay is.", {
            min: 10,
            max: 100,
            step: 5,
            unit: "percent",
          })}
        </Rows>
      </Section>

      <Section title="Performance">
        <Rows>
          {toggleRow(
            "adaptiveRefresh",
            "Slow down when nothing changes",
            "Lowers the refresh rate while a source stands still, and speeds up again at the first change.",
            "performanceControls",
          )}
          {sliderRow(
            "resolutionScalePercent",
            "Capture resolution",
            "Lower values use less memory and graphics power.",
            { min: 25, max: 100, step: 25, unit: "percent" },
            "performanceControls",
          )}
        </Rows>
      </Section>

      <Section title="Positioning">
        <Rows>
          {toggleRow(
            "snappingEnabled",
            "Snap while dragging",
            "Overlays line up with screen edges, corners and each other.",
            "snapping",
          )}
          {sliderRow(
            "snapDistancePx",
            "Snap distance",
            "How close an overlay must come before it snaps.",
            { min: 1, max: 64, step: 1, unit: "pixels" },
            "snapping",
          )}
        </Rows>
      </Section>

      <Section title="Privacy">
        <Rows>
          {toggleRow(
            "excludeOverlaysFromCapture",
            "Hide new overlays from screen sharing",
            canExclude === false
              ? "This system does not let apps hide a window from recordings and shared screens, so the setting has no effect here."
              : `Keeps new overlays out of recordings and shared screens. Some apps may still capture them. Each overlay can have its own.${
                  platform === "windows" ? ` ${WINDOWS_EXCLUSION_NOTE}` : ""
                }`,
          )}
        </Rows>
        <p className="mt-2 text-muted text-xs">
          Everything stays on this computer. Nothing you capture is recorded, saved or sent
          anywhere.
        </p>
      </Section>

      <Section title="Permissions">
        <PermissionStatus />
      </Section>

      <Section title="Startup">
        <Rows>
          {toggleRow(
            "launchAtStartup",
            "Open at login",
            "Starts the app when you sign in to your computer.",
          )}
          {toggleRow(
            "startMinimized",
            "Start in the tray",
            "Opens without showing this window. Use the tray icon to bring it up.",
          )}
          {toggleRow(
            "restoreLastLayout",
            "Restore the last layout",
            "Opens the saved layout you used last when the app starts.",
            "layoutRestore",
          )}
          {toggleRow(
            "closeToTray",
            "Keep running when the window is closed",
            "Overlays stay open. Use the tray icon to bring the window back or to quit.",
          )}
        </Rows>
      </Section>

      <Section title="Updates">
        <Rows>
          {toggleRow(
            "checkForUpdates",
            "Check for updates",
            "The app looks once a day and tells you. It is the only time it goes online. Turn it off to stay fully offline.",
          )}
          <UpdateRow />
        </Rows>
      </Section>

      <Section title="Help">
        <Help />
      </Section>

      <Section title="About">
        <AboutDetails />
      </Section>

      <Section title="Reset">
        <div className="flex items-center justify-between gap-6 rounded-lg border border-border px-3.5 py-2.5">
          <p className="text-muted text-sm">
            Puts every setting on this screen back to its default. Overlays, layouts and shortcuts
            are not changed.
            {persistent ? "" : " Settings are not being saved in this session."}
          </p>
          <Button onClick={() => setConfirmingReset(true)}>Reset settings</Button>
        </div>
      </Section>

      <ConfirmDialog
        open={confirmingReset}
        onOpenChange={setConfirmingReset}
        title="Reset all settings?"
        description="Every setting on this screen goes back to its default."
        confirmLabel="Reset"
        onConfirm={() => {
          void reset().then((saved) => {
            if (saved) showToast({ title: "Settings reset" });
          });
        }}
      />
    </>
  );
}

function Rows({ children }: { children: React.ReactNode }) {
  return <ul className="divide-y divide-border rounded-lg border border-border">{children}</ul>;
}

/** Whether the system can capture, and on macOS whether the app is allowed to. */
function PermissionStatus() {
  const appInfo = useAppInfoStore((store) => store.state);
  const capture = useCaptureStore((store) => store.status);
  const loadStatus = useCaptureStore((store) => store.loadStatus);

  if (appInfo.status !== "ready" || !capture) {
    return <p className="text-muted text-sm">Checking…</p>;
  }
  const { captureSupported, needsPermission } = capture.capabilities;
  const denied = captureSupported && capture.permission === "denied";
  const text = !captureSupported
    ? "Not available on this system"
    : denied
      ? "Not allowed"
      : "Allowed";

  return (
    <Rows>
      <li className="px-3.5 py-2.5">
        <div className="flex items-center justify-between gap-6">
          <span className="font-medium">Screen capture</span>
          <span className={captureSupported && !denied ? "text-success" : "text-danger"}>
            {text}
          </span>
        </div>
        {needsPermission && denied ? (
          <div className="mt-3">
            <ScreenRecordingGuide onCheck={loadStatus} />
          </div>
        ) : needsPermission ? (
          <p className="mt-1 text-muted text-xs">
            To change this, open System Settings, then Privacy & Security, then Screen & System
            Audio Recording.
          </p>
        ) : null}
      </li>
    </Rows>
  );
}

/** Getting help: the introduction once more, the log for whoever helps, and the licenses. */
function Help() {
  const showAgain = useOnboardingStore((store) => store.showAgain);
  return (
    <Rows>
      <SettingRow
        label="Introduction"
        description="What the app does, the way out of any situation, and the first choices."
      >
        {({ descriptionId }) => (
          <Button size="sm" aria-describedby={descriptionId} onClick={showAgain}>
            Show again
          </Button>
        )}
      </SettingRow>
      <SettingRow
        label="Log file"
        description="Notes what went wrong, for when you ask for help. It holds no window titles and nothing from your screen, and it is never sent anywhere by the app."
      >
        {({ descriptionId }) => (
          <Button
            size="sm"
            aria-describedby={descriptionId}
            onClick={() => {
              openLogs().catch((error: unknown) =>
                showToast({
                  tone: "error",
                  title: "The log could not be shown",
                  description: describeError(error),
                }),
              );
            }}
          >
            Open folder
          </Button>
        )}
      </SettingRow>
      <SettingRow
        label="Open source licenses"
        description="The software of others that this app contains, and its licenses."
      >
        {({ descriptionId }) => (
          <Button
            size="sm"
            aria-describedby={descriptionId}
            onClick={() => {
              openLicenses().catch((error: unknown) =>
                showToast({
                  tone: "error",
                  title: "The licenses could not be shown",
                  description: describeError(error),
                }),
              );
            }}
          >
            Show licenses
          </Button>
        )}
      </SettingRow>
    </Rows>
  );
}

function AboutDetails() {
  const appInfo = useAppInfoStore((store) => store.state);
  if (appInfo.status === "error") {
    return (
      <p role="alert" className="text-danger text-sm">
        {appInfo.message}
      </p>
    );
  }
  if (appInfo.status !== "ready") {
    return (
      <p role="status" className="text-muted text-sm">
        Loading…
      </p>
    );
  }
  const { info } = appInfo;
  return (
    <dl
      data-selectable=""
      className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1.5 rounded-lg border border-border px-3.5 py-3"
    >
      <dt className="text-muted">Version</dt>
      <dd>{info.version}</dd>
      <dt className="text-muted">System</dt>
      <dd>
        {PLATFORM_NAMES[info.platform]} ({info.arch})
      </dd>
    </dl>
  );
}
