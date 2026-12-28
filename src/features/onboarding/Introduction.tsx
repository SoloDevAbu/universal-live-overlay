import {
  CircleCheck,
  EyeOff,
  HardDrive,
  type LucideIcon,
  MonitorPlay,
  WifiOff,
} from "lucide-react";
import { type ReactNode, useEffect, useRef } from "react";
import { useNavigate } from "react-router";
import { APP_NAME, isScreen } from "@/app/routes";
import { Button, SettingRow, ShortcutKeys, Switch } from "@/components/ui";
import {
  ScreenRecordingGuide,
  useNeedsScreenRecording,
} from "@/features/permission/ScreenRecordingGuide";
import { onIpcEvent } from "@/ipc/events";
import { isMac } from "@/lib/platform";
import { useCaptureStore } from "@/stores/capture";
import { useLicenseStore } from "@/stores/license";
import { INTRODUCTION_STEPS, type IntroductionStep, useOnboardingStore } from "@/stores/onboarding";
import { useSettingsStore } from "@/stores/settings";
import { EMERGENCY_ACTION_ID, useShortcutsStore } from "@/stores/shortcuts";

/**
 * Shown in place of the app at the first start: what it does, the one
 * permission it needs, how to get out of any situation, and the two choices
 * that reach outside the app. It can be left at any step.
 */
export function Introduction() {
  const step = useOnboardingStore((store) => store.step);
  const goTo = useOnboardingStore((store) => store.goTo);
  const finish = useOnboardingStore((store) => store.finish);
  const needsPermission = useCaptureStore(
    (store) => store.status?.capabilities.needsPermission ?? false,
  );
  const headingRef = useRef<HTMLHeadingElement>(null);
  const navigate = useNavigate();

  useEffect(() => {
    document.title = `Welcome · ${APP_NAME}`;
    void useCaptureStore.getState().loadStatus();
    const stopFollowing = useShortcutsStore.getState().follow();
    return () => {
      stopFollowing();
      // The app takes the place of the introduction: the keyboard and a
      // screen reader go on at the heading of its first screen.
      setTimeout(() => document.querySelector<HTMLElement>("main h1")?.focus());
    };
  }, []);

  // The tray menu and the shortcuts work from the first moment on. Somebody
  // who asks for a screen there does not need the introduction any more.
  useEffect(
    () =>
      onIpcEvent("app:navigate", (path) => {
        if (!isScreen(path)) return;
        navigate(path);
        finish();
      }),
    [navigate, finish],
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: each step is a new page to read from its heading.
  useEffect(() => {
    headingRef.current?.focus();
  }, [step]);

  // The permission step exists only where the system asks for one.
  const steps = INTRODUCTION_STEPS.filter((name) => name !== "permission" || needsPermission);
  const index = Math.max(steps.indexOf(step), 0);
  const { title, body } = STEPS[steps[index] ?? "welcome"];
  const previous = steps[index - 1];
  const next = steps[index + 1];

  function leave(path: string) {
    navigate(path);
    finish();
  }

  return (
    <main className="flex h-full flex-col items-center overflow-y-auto px-8 py-10">
      <div className="my-auto w-full max-w-xl">
        <p className="text-muted text-xs">
          Step {index + 1} of {steps.length}
        </p>
        <h1 ref={headingRef} tabIndex={-1} className="mt-1 font-semibold text-2xl tracking-tight">
          {title}
        </h1>
        <div className="mt-4">{body()}</div>

        <div className="mt-8 flex items-center gap-2">
          {previous ? <Button onClick={() => goTo(previous)}>Back</Button> : null}
          {next ? (
            <>
              <Button variant="primary" onClick={() => goTo(next)}>
                Continue
              </Button>
              <Button variant="ghost" className="ml-auto" onClick={() => leave("/")}>
                Skip introduction
              </Button>
            </>
          ) : (
            <>
              <Button variant="primary" onClick={() => leave("/capture")}>
                Start a capture
              </Button>
              <Button variant="ghost" className="ml-auto" onClick={() => leave("/")}>
                Look around first
              </Button>
            </>
          )}
        </div>
      </div>
    </main>
  );
}

const STEPS: Record<IntroductionStep, { title: string; body: () => ReactNode }> = {
  welcome: { title: `Welcome to ${APP_NAME}`, body: () => <Welcome /> },
  permission: { title: "Allow screen recording", body: () => <Permission /> },
  wayOut: { title: "There is always a way back", body: () => <WayOut /> },
  choices: { title: "Two choices before you start", body: () => <Choices /> },
};

function Point({ icon: Icon, children }: { icon: LucideIcon; children: ReactNode }) {
  return (
    <li className="flex items-start gap-3 px-3.5 py-3">
      <Icon className="mt-0.5 size-4 shrink-0 text-accent" aria-hidden="true" />
      <span>{children}</span>
    </li>
  );
}

function Points({ children }: { children: ReactNode }) {
  return <ul className="divide-y divide-border rounded-lg border border-border">{children}</ul>;
}

function Welcome() {
  return (
    <>
      <p className="mb-4 text-muted">
        Turn a window, a part of your screen or a whole monitor into a live, floating mini-window
        that stays in view while you work.
      </p>
      <Points>
        <Point icon={HardDrive}>
          Everything stays on this computer. Nothing you capture is recorded, saved or sent
          anywhere.
        </Point>
        <Point icon={WifiOff}>
          No account and no tracking. The app works without the internet. It goes online only to
          look for updates once a day, and you can switch that off.
        </Point>
        <Point icon={EyeOff}>
          Windows that protect their content, such as some video players, stay protected and show up
          black.
        </Point>
      </Points>
    </>
  );
}

function Permission() {
  const needed = useNeedsScreenRecording();
  const loadStatus = useCaptureStore((store) => store.loadStatus);
  if (!needed) {
    return (
      <p role="status" className="flex items-center gap-2">
        <CircleCheck className="size-4 shrink-0 text-success" aria-hidden="true" />
        Screen recording is allowed. You are all set.
      </p>
    );
  }
  return (
    <>
      <p className="mb-4 text-muted">
        macOS asks for your permission before an app may show your windows and displays. It calls
        this screen recording, but nothing is recorded. You can also do this later: the app asks
        again when you start a capture.
      </p>
      <ScreenRecordingGuide onCheck={loadStatus} />
    </>
  );
}

function WayOut() {
  const shortcut = useShortcutsStore((store) => store.bindings[EMERGENCY_ACTION_ID]);
  const unavailable = useShortcutsStore(
    (store) => store.statuses[EMERGENCY_ACTION_ID] === "unavailable",
  );
  const tray = isMac() ? "menu bar" : "tray next to the clock";
  return (
    <>
      <p className="mb-4 text-muted">
        An overlay can let clicks pass through to what is behind it, so you cannot always grab it
        with the mouse. Emergency recovery turns that off and hides every overlay, from any app.
      </p>
      {shortcut ? (
        <div className="mb-4 flex items-center justify-between gap-4 rounded-lg border border-border bg-surface-raised px-3.5 py-3">
          <span className="font-medium">Emergency recovery</span>
          <ShortcutKeys shortcut={shortcut} />
        </div>
      ) : null}
      {unavailable ? (
        <p role="status" className="mb-4 text-sm text-warning">
          Another program uses these keys right now. Choose others under Keyboard shortcuts.
        </p>
      ) : null}
      <Points>
        <Point icon={MonitorPlay}>
          The app keeps running in the {tray} when you close its window. Its icon there opens the
          window, has emergency recovery too, and quits the app.
        </Point>
      </Points>
    </>
  );
}

function Choices() {
  const settings = useSettingsStore((store) => store.settings);
  const update = useSettingsStore((store) => store.update);
  const free = useLicenseStore((store) => store.status?.tier === "free");
  const choices = [
    {
      key: "checkForUpdates",
      label: "Check for updates",
      description:
        "Once a day. The only time the app goes online. Nothing is installed without asking you.",
    },
    {
      key: "launchAtStartup",
      label: "Open at login",
      description: "Starts the app when you sign in to your computer.",
    },
  ] as const;
  return (
    <>
      <ul className="divide-y divide-border rounded-lg border border-border">
        {choices.map(({ key, label, description }) => (
          <SettingRow key={key} label={label} description={description}>
            {({ labelId, descriptionId }) => (
              <Switch
                aria-labelledby={labelId}
                aria-describedby={descriptionId}
                checked={settings[key]}
                onCheckedChange={(checked) => void update({ [key]: checked })}
              />
            )}
          </SettingRow>
        ))}
      </ul>
      <p className="mt-3 text-muted text-sm">
        You can change both under Settings at any time.
        {free ? " If you have a license key, enter it under License." : ""}
      </p>
    </>
  );
}
