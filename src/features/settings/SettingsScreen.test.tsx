import { mockIPC } from "@tauri-apps/api/mocks";
import { screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { CommandError } from "@/ipc/commands";
import { APPEARANCE_HINT_KEY, DEFAULT_SETTINGS } from "@/stores/settings";
import { mockBackend, renderApp } from "@/test/render";

/** The settings screen once the stored settings are shown. */
async function open(options: Parameters<typeof mockBackend>[0] = {}) {
  const backend = mockBackend(options);
  const view = renderApp("/settings");
  await waitFor(() => expect(backend.callsOf("settings_get")).toHaveLength(1));
  await screen.findByText(/\(x86_64\)|\(aarch64\)/);
  return { backend, ...view };
}

describe("Settings", () => {
  it("groups settings into named sections", async () => {
    await open();

    for (const name of [
      "Appearance",
      "New overlays",
      "Performance",
      "Positioning",
      "Privacy",
      "Permissions",
      "Startup",
      "Updates",
      "Help",
      "About",
      "Reset",
    ]) {
      expect(screen.getByRole("region", { name })).toBeInTheDocument();
    }
  });

  it("follows the system appearance by default", async () => {
    await open();

    expect(screen.getByRole("radio", { name: "System" })).toBeChecked();
    expect(document.documentElement).not.toHaveAttribute("data-theme");
  });

  it("applies a light or dark choice at once and saves it", async () => {
    const { user, backend } = await open();

    await user.click(screen.getByRole("radio", { name: "Dark" }));
    expect(document.documentElement).toHaveAttribute("data-theme", "dark");
    await waitFor(() => expect(backend.settings().appearance).toBe("dark"));
    expect(localStorage.getItem(APPEARANCE_HINT_KEY)).toBe("dark");

    await user.click(screen.getByRole("radio", { name: "Light" }));
    expect(document.documentElement).toHaveAttribute("data-theme", "light");

    await user.click(screen.getByRole("radio", { name: "System" }));
    expect(document.documentElement).not.toHaveAttribute("data-theme");
    await waitFor(() => expect(backend.settings().appearance).toBe("system"));
  });

  it("starts with the stored settings", async () => {
    await open({ settings: { appearance: "dark", checkForUpdates: false, snapDistancePx: 20 } });

    await waitFor(() => expect(document.documentElement).toHaveAttribute("data-theme", "dark"));
    expect(screen.getByRole("radio", { name: "Dark" })).toBeChecked();
    expect(screen.getByRole("switch", { name: "Check for updates" })).not.toBeChecked();
    expect(screen.getByRole("slider", { name: "Snap distance" })).toHaveAttribute(
      "aria-valuetext",
      "20 pixels",
    );
  });

  it.each([
    ["Slow down when nothing changes", "adaptiveRefresh"],
    ["Snap while dragging", "snappingEnabled"],
    ["Hide new overlays from screen sharing", "excludeOverlaysFromCapture"],
    ["Open at login", "launchAtStartup"],
    ["Start in the tray", "startMinimized"],
    ["Restore the last layout", "restoreLastLayout"],
    ["Keep running when the window is closed", "closeToTray"],
    ["Check for updates", "checkForUpdates"],
  ] as const)("toggles '%s' and saves only that", async (label, key) => {
    const { user, backend } = await open();
    const control = screen.getByRole("switch", { name: label });
    expect(control).toHaveAccessibleDescription();
    expect(control.getAttribute("aria-checked")).toBe(String(DEFAULT_SETTINGS[key]));

    await user.click(control);

    await waitFor(() =>
      expect(backend.callsOf("settings_update")).toEqual([
        { patch: { [key]: !DEFAULT_SETTINGS[key] } },
      ]),
    );
    expect(backend.settings()).toEqual({ ...DEFAULT_SETTINGS, [key]: !DEFAULT_SETTINGS[key] });
    expect(control.getAttribute("aria-checked")).toBe(String(!DEFAULT_SETTINGS[key]));
  });

  it("has update checks on by default with a switch to go fully offline", async () => {
    await open();
    const control = screen.getByRole("switch", { name: "Check for updates" });
    expect(control).toBeChecked();
    expect(control).toHaveAccessibleDescription(/stay fully offline/);
  });

  it("sets the default refresh rate, opacity and capture resolution", async () => {
    const { user, backend } = await open();

    await user.click(screen.getByRole("combobox", { name: "Default refresh rate" }));
    await user.click(await screen.findByRole("option", { name: "15 FPS" }));
    await waitFor(() => expect(backend.settings().defaultRefreshRate).toBe("fps15"));

    const resolution = screen.getByRole("slider", { name: "Capture resolution" });
    resolution.focus();
    await user.keyboard("{ArrowLeft}");
    await waitFor(() => expect(backend.settings().resolutionScalePercent).toBe(75));
    await user.keyboard("{Home}{ArrowLeft}");
    await waitFor(() => expect(backend.settings().resolutionScalePercent).toBe(25));
    expect(resolution).toHaveAttribute("aria-valuetext", "25 percent");

    screen.getByRole("slider", { name: "Default opacity" }).focus();
    await user.keyboard("{ArrowLeft}");
    await waitFor(() => expect(backend.settings().defaultOpacityPercent).toBe(95));
  });

  it("shows the stored value again and says so when a change cannot be saved", async () => {
    const { user, backend } = await open();
    backend.failNext("settings_update", { code: "storage", message: "disk full" });
    const control = screen.getByRole("switch", { name: "Open at login" });

    await user.click(control);

    expect(await screen.findByText("The setting could not be saved")).toBeInTheDocument();
    await waitFor(() => expect(control).not.toBeChecked());
  });

  it("resets every setting after confirmation", async () => {
    const { user, backend } = await open({
      settings: { closeToTray: false, defaultRefreshRate: "fps60" },
    });
    await waitFor(() =>
      expect(screen.getByRole("switch", { name: /Keep running/ })).not.toBeChecked(),
    );

    await user.click(screen.getByRole("button", { name: "Reset settings" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Cancel" }));
    expect(backend.callsOf("settings_reset")).toEqual([]);

    await user.click(screen.getByRole("button", { name: "Reset settings" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Reset" }));

    expect(await screen.findByText("Settings reset")).toBeInTheDocument();
    expect(backend.settings()).toEqual(DEFAULT_SETTINGS);
    expect(screen.getByRole("switch", { name: /Keep running/ })).toBeChecked();
  });

  it("does not claim a reset that failed", async () => {
    const { user, backend } = await open({ settings: { closeToTray: false } });
    backend.failNext("settings_reset", { code: "storage", message: "disk full" });

    await user.click(screen.getByRole("button", { name: "Reset settings" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Reset" }));

    expect(await screen.findByText("The settings could not be reset")).toBeInTheDocument();
    expect(screen.queryByText("Settings reset")).toBeNull();
    await waitFor(() =>
      expect(screen.getByRole("switch", { name: /Keep running/ })).not.toBeChecked(),
    );
  });

  it("says next to the screen sharing setting what Windows does while a monitor is captured", async () => {
    await open();
    expect(
      screen.getByRole("switch", { name: "Hide new overlays from screen sharing" }),
    ).toHaveAccessibleDescription(/While any overlay shows a whole monitor or a screen region/);
  });

  it("says when the system cannot hide overlays from screen sharing", async () => {
    await open({
      appInfo: { platform: "macos", arch: "aarch64" },
      capture: { canExcludeFromCapture: false },
    });
    await waitFor(() =>
      expect(
        screen.getByRole("switch", { name: "Hide new overlays from screen sharing" }),
      ).toHaveAccessibleDescription(/has no effect here/),
    );
  });

  it("shows app details and the capture permission", async () => {
    await open();

    const about = screen.getByRole("region", { name: "About" });
    expect(within(about).getByText("Windows (x86_64)")).toBeInTheDocument();
    expect(within(about).getByText("0.1.0")).toBeInTheDocument();
    const permissions = screen.getByRole("region", { name: "Permissions" });
    expect(await within(permissions).findByText("Allowed")).toBeInTheDocument();
    expect(within(permissions).queryByText(/System Settings/)).toBeNull();
  });

  it("explains when capture is unavailable", async () => {
    mockBackend({ appInfo: { platform: "other", captureSupported: false } });
    renderApp("/settings");

    expect(await screen.findByText("Not available on this system")).toBeInTheDocument();
    expect(screen.getByText(/Unsupported system/)).toBeInTheDocument();
  });

  it("lets a macOS user allow screen recording, and explains the restart", async () => {
    const { user, backend } = await open({
      appInfo: { platform: "macos", arch: "aarch64" },
      permission: "denied",
    });
    const permissions = within(screen.getByRole("region", { name: "Permissions" }));

    expect(await permissions.findByText("Not allowed")).toBeInTheDocument();
    expect(
      permissions.getByText(/only after you quit the app and open it again/),
    ).toBeInTheDocument();
    await user.click(permissions.getByRole("button", { name: "Allow screen recording" }));

    await waitFor(() => expect(backend.callsOf("capture_request_permission")).toHaveLength(1));
    await waitFor(() =>
      expect(permissions.queryByRole("button", { name: "Allow screen recording" })).toBeNull(),
    );
    expect(screen.getByText("macOS (aarch64)")).toBeInTheDocument();
  });

  it("tells macOS users where the permission can be changed", async () => {
    await open({ appInfo: { platform: "macos", arch: "aarch64" } });
    expect(await screen.findByText(/To change this, open System Settings/)).toBeInTheDocument();
  });

  it("stays usable and says what failed when the native side does not answer", async () => {
    const failure: CommandError = {
      code: "storage",
      message: "Could not read the settings database.",
    };
    mockIPC(() => {
      throw failure;
    });

    renderApp("/settings");

    expect(await screen.findByText(failure.message)).toBeInTheDocument();
    expect(await screen.findByText(/Your saved settings could not be read/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Try again" })).toBeEnabled();
    expect(screen.getByRole("switch", { name: "Open at login" })).toBeEnabled();
  });

  it("opens the folder of the log file, and says so when that fails", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/settings");
    await user.click(screen.getByRole("button", { name: "Open folder" }));
    expect(backend.callsOf("logs_open")).toHaveLength(1);

    backend.failNext("logs_open", { code: "internal", message: "It could not be opened." });
    await user.click(screen.getByRole("button", { name: "Open folder" }));
    expect(await screen.findByText("It could not be opened.")).toBeInTheDocument();
  });

  it("shows the licenses of the software in the app, and says so when that fails", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/settings");
    await user.click(screen.getByRole("button", { name: "Show licenses" }));
    expect(backend.callsOf("licenses_open")).toHaveLength(1);

    backend.failNext("licenses_open", { code: "internal", message: "There is no such file." });
    await user.click(screen.getByRole("button", { name: "Show licenses" }));
    expect(await screen.findByText("There is no such file.")).toBeInTheDocument();
  });
});
