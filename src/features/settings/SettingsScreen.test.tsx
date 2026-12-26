import { mockIPC } from "@tauri-apps/api/mocks";
import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { CommandError } from "@/ipc/commands";
import { DEFAULT_SETTINGS } from "@/ipc/models";
import { SETTINGS_STORAGE_KEY, useSettingsStore } from "@/stores/settings";
import { APP_INFO, mockAppInfo, renderApp } from "@/test/render";

const settings = () => useSettingsStore.getState().settings;

describe("Settings", () => {
  it("groups settings into named sections", () => {
    mockAppInfo();
    renderApp("/settings");

    for (const name of [
      "Appearance",
      "Performance",
      "Privacy",
      "Permissions",
      "Startup",
      "Updates",
      "About",
    ]) {
      expect(screen.getByRole("region", { name })).toBeInTheDocument();
    }
  });

  it("follows the system appearance by default", () => {
    mockAppInfo();
    renderApp("/settings");

    expect(screen.getByRole("radio", { name: "System" })).toBeChecked();
    expect(document.documentElement).not.toHaveAttribute("data-theme");
  });

  it("applies a light or dark choice at once and remembers it", async () => {
    mockAppInfo();
    const { user } = renderApp("/settings");

    await user.click(screen.getByRole("radio", { name: "Dark" }));
    expect(document.documentElement).toHaveAttribute("data-theme", "dark");
    expect(
      JSON.parse(localStorage.getItem(SETTINGS_STORAGE_KEY) ?? "{}").state.settings.theme,
    ).toBe("dark");

    await user.click(screen.getByRole("radio", { name: "Light" }));
    expect(document.documentElement).toHaveAttribute("data-theme", "light");

    await user.click(screen.getByRole("radio", { name: "System" }));
    expect(document.documentElement).not.toHaveAttribute("data-theme");
  });

  it("starts with a saved appearance choice", () => {
    mockAppInfo();
    useSettingsStore.getState().update({ theme: "dark" });
    renderApp("/");
    expect(document.documentElement).toHaveAttribute("data-theme", "dark");
  });

  it.each([
    ["Hide overlays from screen sharing", "excludeOverlaysFromCapture"],
    ["Open at login", "launchAtStartup"],
    ["Restore the last layout", "restoreLastLayout"],
    ["Keep running when the window is closed", "closeToTray"],
    ["Check for updates", "checkForUpdates"],
  ] as const)("toggles '%s'", async (label, key) => {
    mockAppInfo();
    const { user } = renderApp("/settings");
    const control = screen.getByRole("switch", { name: label });
    expect(control).toHaveAccessibleDescription();
    expect(control.getAttribute("aria-checked")).toBe(String(DEFAULT_SETTINGS[key]));

    await user.click(control);

    expect(settings()[key]).toBe(!DEFAULT_SETTINGS[key]);
    expect(settings()).toEqual({ ...DEFAULT_SETTINGS, [key]: !DEFAULT_SETTINGS[key] });
  });

  it("has update checks on by default with a switch to go fully offline", () => {
    mockAppInfo();
    renderApp("/settings");
    const control = screen.getByRole("switch", { name: "Check for updates" });
    expect(control).toBeChecked();
    expect(control).toHaveAccessibleDescription(/stay fully offline/);
  });

  it("sets the default refresh rate and capture resolution", async () => {
    mockAppInfo();
    const { user } = renderApp("/settings");

    await user.click(screen.getByRole("combobox", { name: "Default refresh rate" }));
    await user.click(await screen.findByRole("option", { name: "15 FPS" }));
    expect(settings().defaultRefreshRate).toBe("fps15");

    const slider = screen.getByRole("slider", { name: "Capture resolution" });
    slider.focus();
    await user.keyboard("{ArrowLeft}");
    expect(settings().captureScale).toBe(75);
    await user.keyboard("{Home}{ArrowLeft}");
    expect(settings().captureScale).toBe(25);
    expect(slider).toHaveAttribute("aria-valuetext", "25 percent");
  });

  it("shows app details returned by the native side", async () => {
    mockAppInfo();
    renderApp("/settings");

    const about = screen.getByRole("region", { name: "About" });
    expect(within(about).getByRole("status")).toHaveTextContent("Loading");
    expect(await within(about).findByText("Windows (x86_64)")).toBeInTheDocument();
    expect(within(about).getByText("0.1.0")).toBeInTheDocument();
    expect(
      within(screen.getByRole("region", { name: "Permissions" })).getByText("Available"),
    ).toBeInTheDocument();
  });

  it("explains when capture is unavailable", async () => {
    mockAppInfo({ ...APP_INFO, platform: "other", captureSupported: false });
    renderApp("/settings");

    expect(await screen.findByText("Not available on this system")).toBeInTheDocument();
    expect(screen.getByText(/Unsupported system/)).toBeInTheDocument();
  });

  it("tells macOS users where the screen recording permission is", async () => {
    mockAppInfo({ ...APP_INFO, platform: "macos", arch: "aarch64" });
    renderApp("/settings");

    expect(await screen.findByText(/Screen & System Audio Recording/)).toBeInTheDocument();
    expect(screen.getByText("macOS (aarch64)")).toBeInTheDocument();
  });

  it("shows the native error message when the app details fail to load", async () => {
    const failure: CommandError = {
      code: "storage",
      message: "Could not read the settings database.",
    };
    mockIPC(() => {
      throw failure;
    });

    renderApp("/settings");

    expect(await screen.findByRole("alert")).toHaveTextContent(failure.message);
    // The rest of the screen still works.
    expect(screen.getByRole("switch", { name: "Open at login" })).toBeEnabled();
  });
});
