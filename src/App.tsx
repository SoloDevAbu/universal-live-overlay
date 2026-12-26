import { useEffect, useState } from "react";
import { type AppInfo, getAppInfo, isCommandError } from "@/ipc/commands";

type LoadState =
  { status: "loading" } | { status: "ready"; info: AppInfo } | { status: "error"; message: string };

const PLATFORM_NAMES: Record<AppInfo["platform"], string> = {
  windows: "Windows",
  macos: "macOS",
  other: "Unsupported system",
};

export function App() {
  const [state, setState] = useState<LoadState>({ status: "loading" });

  useEffect(() => {
    let cancelled = false;
    getAppInfo()
      .then((info) => {
        if (!cancelled) setState({ status: "ready", info });
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        const message = isCommandError(error)
          ? error.message
          : "The app could not start correctly.";
        setState({ status: "error", message });
      });
    return () => {
      cancelled = true;
    };
  }, []);

  return (
    <main className="flex min-h-screen flex-col items-center justify-center gap-6 p-10">
      <header className="text-center">
        <h1 className="font-semibold text-2xl tracking-tight">Universal Live Overlay</h1>
        <p className="mt-2 max-w-md text-muted text-sm">
          Turn any part of your screen into a live, floating mini-window.
        </p>
      </header>
      <StatusCard state={state} />
    </main>
  );
}

function StatusCard({ state }: { state: LoadState }) {
  if (state.status === "loading") {
    return (
      <p role="status" className="text-muted text-sm">
        Starting…
      </p>
    );
  }
  if (state.status === "error") {
    return (
      <p role="alert" className="text-danger text-sm">
        {state.message}
      </p>
    );
  }
  const { info } = state;
  return (
    <dl className="grid grid-cols-[auto_auto] gap-x-6 gap-y-2 rounded-xl border border-border bg-surface-raised px-6 py-4 text-sm">
      <dt className="text-muted">Version</dt>
      <dd>{info.version}</dd>
      <dt className="text-muted">System</dt>
      <dd>
        {PLATFORM_NAMES[info.platform]} ({info.arch})
      </dd>
      <dt className="text-muted">Screen capture</dt>
      <dd>{info.captureSupported ? "Available" : "Not available on this system"}</dd>
    </dl>
  );
}
