import { PageHeader, Section, SegmentedControl, Select, Slider, Switch } from "@/components/ui";
import { SettingRow } from "@/components/ui/SettingRow";
import { REFRESH_RATE_LABELS, type RefreshRate, type Settings, type Theme } from "@/ipc/models";
import { useAppInfoStore } from "@/stores/appInfo";
import { useSettingsStore } from "@/stores/settings";

const THEME_OPTIONS: ReadonlyArray<{ value: Theme; label: string }> = [
  { value: "system", label: "System" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

const REFRESH_RATE_OPTIONS = (Object.keys(REFRESH_RATE_LABELS) as RefreshRate[]).map((value) => ({
  value,
  label: REFRESH_RATE_LABELS[value],
}));

const PLATFORM_NAMES = {
  windows: "Windows",
  macos: "macOS",
  other: "Unsupported system",
} as const;

type BooleanSetting = {
  [K in keyof Settings]: Settings[K] extends boolean ? K : never;
}[keyof Settings];

export function SettingsScreen() {
  const settings = useSettingsStore((store) => store.settings);
  const update = useSettingsStore((store) => store.update);

  function toggleRow(key: BooleanSetting, label: string, description: string) {
    return (
      <SettingRow label={label} description={description}>
        {({ labelId, descriptionId }) => (
          <Switch
            aria-labelledby={labelId}
            aria-describedby={descriptionId}
            checked={settings[key]}
            onCheckedChange={(checked) => update({ [key]: checked })}
          />
        )}
      </SettingRow>
    );
  }

  return (
    <>
      <PageHeader title="Settings" />

      <Section title="Appearance">
        <Rows>
          <SettingRow
            label="Theme"
            description="System follows your computer's light or dark mode."
          >
            {() => (
              <SegmentedControl
                label="Theme"
                value={settings.theme}
                options={THEME_OPTIONS}
                onValueChange={(theme) => update({ theme })}
              />
            )}
          </SettingRow>
        </Rows>
      </Section>

      <Section title="Performance">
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
                onValueChange={(defaultRefreshRate) => update({ defaultRefreshRate })}
              />
            )}
          </SettingRow>
          <SettingRow
            label="Capture resolution"
            description="Lower values use less memory and graphics power."
          >
            {() => (
              <>
                <Slider
                  label="Capture resolution"
                  className="w-40"
                  min={25}
                  max={100}
                  step={25}
                  value={settings.captureScale}
                  valueText={`${settings.captureScale} percent`}
                  onValueChange={(captureScale) => update({ captureScale })}
                />
                <span className="w-10 text-right text-muted text-xs tabular-nums">
                  {settings.captureScale}%
                </span>
              </>
            )}
          </SettingRow>
        </Rows>
      </Section>

      <Section title="Privacy">
        <Rows>
          {toggleRow(
            "excludeOverlaysFromCapture",
            "Hide overlays from screen sharing",
            "Keeps overlays out of recordings and shared screens where the system supports it. Some apps may still capture them.",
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
            "Starts in the background when you sign in to your computer.",
          )}
          {toggleRow(
            "restoreLastLayout",
            "Restore the last layout",
            "Reopens the overlays you had when the app was closed.",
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
            "The only time the app goes online. Turn it off to stay fully offline.",
          )}
        </Rows>
      </Section>

      <Section title="About">
        <AboutDetails />
      </Section>
    </>
  );
}

function Rows({ children }: { children: React.ReactNode }) {
  return <ul className="divide-y divide-border rounded-lg border border-border">{children}</ul>;
}

function PermissionStatus() {
  const appInfo = useAppInfoStore((store) => store.state);
  if (appInfo.status !== "ready") {
    return <p className="text-muted text-sm">Checking…</p>;
  }
  const { captureSupported, platform } = appInfo.info;
  return (
    <Rows>
      <li className="px-3.5 py-2.5">
        <div className="flex items-center justify-between gap-6">
          <span className="font-medium">Screen capture</span>
          <span className={captureSupported ? "text-success" : "text-danger"}>
            {captureSupported ? "Available" : "Not available on this system"}
          </span>
        </div>
        {platform === "macos" ? (
          <p className="mt-1 text-muted text-xs">
            macOS asks for permission the first time you capture. To change it later, open System
            Settings, then Privacy &amp; Security, then Screen &amp; System Audio Recording.
          </p>
        ) : null}
      </li>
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
