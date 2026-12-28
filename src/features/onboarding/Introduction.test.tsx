import { emit } from "@tauri-apps/api/event";
import { act, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { INTRODUCED_HINT_KEY, STEP_KEY, useOnboardingStore } from "@/stores/onboarding";
import { mockBackend, renderApp } from "@/test/render";

const heading = (name: string) => screen.findByRole("heading", { level: 1, name });
const MAC = { platform: "macos", arch: "aarch64" } as const;

beforeEach(() => localStorage.removeItem(INTRODUCED_HINT_KEY));

/** The app at its first start, as main.tsx opens it. */
function firstStart(options: Parameters<typeof mockBackend>[0] = {}) {
  const backend = mockBackend({ introduced: false, ...options });
  useOnboardingStore.getState().prepare();
  return { backend, ...renderApp() };
}

describe("Introduction", () => {
  it("leads a new user from the welcome to the first capture", async () => {
    const { user, backend } = firstStart();

    expect(await heading("Welcome to Universal Live Overlay")).toHaveFocus();
    expect(document.title).toBe("Welcome · Universal Live Overlay");
    expect(screen.queryByRole("navigation")).toBeNull();
    // Windows asks for no permission, so there are three steps.
    expect(await screen.findByText("Step 1 of 3")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Continue" }));
    expect(await heading("There is always a way back")).toHaveFocus();
    expect(screen.getByText("Control plus Alt plus Shift plus Backspace")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Continue" }));
    await heading("Two choices before you start");
    expect(backend.introduced()).toBe(false);

    await user.click(screen.getByRole("button", { name: "Start a capture" }));
    const first = await heading("New capture");
    await waitFor(() => expect(first).toHaveFocus());
    expect(backend.introduced()).toBe(true);
    expect(localStorage.getItem(INTRODUCED_HINT_KEY)).not.toBeNull();
  });

  it("asks about going online before the app may do it", async () => {
    const { user, backend } = firstStart();
    await user.click(await screen.findByRole("button", { name: "Continue" }));
    await user.click(screen.getByRole("button", { name: "Continue" }));

    const updates = screen.getByRole("switch", { name: "Check for updates" });
    expect(updates).toBeChecked();
    expect(updates).toHaveAccessibleDescription(/only time the app goes online/);
    await user.click(updates);
    await user.click(screen.getByRole("switch", { name: "Open at login" }));

    await waitFor(() =>
      expect(backend.settings()).toMatchObject({ checkForUpdates: false, launchAtStartup: true }),
    );
    expect(backend.introduced()).toBe(false);
  });

  it("can be skipped, and does not come back", async () => {
    const { user, backend, unmount } = firstStart();
    await user.click(await screen.findByRole("button", { name: "Skip introduction" }));

    await heading("Home");
    expect(backend.introduced()).toBe(true);
    unmount();
    useOnboardingStore.getState().prepare();
    expect(useOnboardingStore.getState().state).toBe("done");
  });

  it("shows nothing, not even for a moment, until it is known whether it is needed", async () => {
    const backend = mockBackend({ introduced: false });
    const release = backend.hold("onboarding_needed");
    useOnboardingStore.getState().prepare();
    renderApp();
    expect(screen.queryByRole("heading")).toBeNull();

    release();
    await heading("Welcome to Universal Live Overlay");
  });

  it("opens the app as usual when the question gets no answer", async () => {
    const backend = mockBackend({ introduced: false });
    backend.failNext("onboarding_needed", { code: "internal", message: "No answer." });
    useOnboardingStore.getState().prepare();
    renderApp();
    await heading("Home");
  });

  it("gives way to a screen the tray or a shortcut asks for", async () => {
    const { backend } = firstStart();
    await heading("Welcome to Universal Live Overlay");

    await act(() => emit("app:navigate", "/capture"));

    await heading("New capture");
    expect(backend.introduced()).toBe(true);
  });

  it("can be opened again from the settings", async () => {
    localStorage.setItem(INTRODUCED_HINT_KEY, "1");
    mockBackend();
    const { user } = renderApp("/settings");
    await user.click(screen.getByRole("button", { name: "Show again" }));
    await heading("Welcome to Universal Live Overlay");
    await user.click(screen.getByRole("button", { name: "Skip introduction" }));
    await heading("Home");
  });

  it("says when the emergency keys are taken by another program", async () => {
    const { user } = firstStart();
    await user.click(await screen.findByRole("button", { name: "Continue" }));
    await act(() =>
      emit("shortcuts:changed", [
        {
          action: "emergency",
          accelerator: "Ctrl+Alt+Shift+Backspace",
          defaultAccelerator: "Ctrl+Alt+Shift+Backspace",
          status: "unavailable",
        },
      ]),
    );
    expect(await screen.findByText(/Another program uses these keys/)).toBeInTheDocument();
  });
});

describe("Introduction on macOS", () => {
  it("asks for the permission when the user presses the button, never before", async () => {
    const { user, backend } = firstStart({
      appInfo: MAC,
      permission: "denied",
      permissionAfterRequest: "granted",
    });
    expect(await screen.findByText("Step 1 of 4")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Continue" }));
    await heading("Allow screen recording");
    expect(backend.callsOf("capture_request_permission")).toHaveLength(0);

    await user.click(screen.getByRole("button", { name: "Allow screen recording" }));

    expect(await screen.findByText(/Screen recording is allowed/)).toBeInTheDocument();
    // Only what is needed to start: Accessibility belongs to interactive mode.
    expect(screen.queryByText(/Accessibility/)).toBeNull();
  });

  it("shows the way through System Settings after a no, and notices the yes", async () => {
    const { user, backend } = firstStart({ appInfo: MAC, permission: "denied" });
    await screen.findByText("Step 1 of 4");
    await user.click(screen.getByRole("button", { name: "Continue" }));
    await user.click(await screen.findByRole("button", { name: "Allow screen recording" }));

    expect(await screen.findByText(/macOS asks only once/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Open System Settings" }));
    expect(backend.callsOf("permission_settings_open")).toEqual([
      { permission: "screenRecording" },
    ]);

    // Back in the app after the switch was turned on.
    backend.setPermission("granted");
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    expect(await screen.findByText(/Screen recording is allowed/)).toBeInTheDocument();
  });

  it("goes on at the same step after the restart the permission needs", async () => {
    const { user, backend, unmount } = firstStart({ appInfo: MAC, permission: "denied" });
    await screen.findByText("Step 1 of 4");
    await user.click(screen.getByRole("button", { name: "Continue" }));
    await user.click(await screen.findByRole("button", { name: "Quit and reopen" }));
    expect(backend.callsOf("app_restart")).toHaveLength(1);
    expect(localStorage.getItem(STEP_KEY)).toBe("permission");

    unmount();
    useOnboardingStore.setState(useOnboardingStore.getInitialState(), true);
    firstStart({ appInfo: MAC, permission: "granted" });
    await heading("Allow screen recording");
    expect(await screen.findByText(/Screen recording is allowed/)).toBeInTheDocument();
  });

  it("does not hold up a user who wants to decide later", async () => {
    const { user } = firstStart({ appInfo: MAC, permission: "denied" });
    await screen.findByText("Step 1 of 4");
    await user.click(screen.getByRole("button", { name: "Continue" }));
    await user.click(await screen.findByRole("button", { name: "Continue" }));
    await heading("There is always a way back");
    await user.click(screen.getByRole("button", { name: "Skip introduction" }));

    // The app says what is missing, and where to change it.
    expect(await screen.findByText(/does not let the app show your screen yet/)).toBeVisible();
    await user.click(screen.getByRole("link", { name: "Allow it" }));
    expect(
      await screen.findByRole("heading", { name: "Allow screen recording to continue" }),
    ).toBeInTheDocument();
  });
});
