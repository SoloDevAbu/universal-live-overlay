import { act, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { UpdateStatus } from "@/ipc/commands";
import { makeOverlayInfo, mockBackend, renderApp } from "@/test/render";

const UPDATE = { version: "2.0.0", notes: "Overlays open faster." };

async function openSettings(options: Parameters<typeof mockBackend>[0] = {}) {
  const backend = mockBackend(options);
  const view = renderApp("/settings");
  const section = within(await screen.findByRole("region", { name: "Updates" }));
  await waitFor(() => expect(backend.callsOf("update_status")).toHaveLength(1));
  const play = (status: Partial<UpdateStatus>) => act(() => backend.setUpdates(status));
  return { backend, section, play, ...view };
}

describe("Updates in the settings", () => {
  it("goes from the check to the installation, one step at a time", async () => {
    const { user, backend, section, play } = await openSettings();
    expect(await section.findByText("Not checked yet")).toBeInTheDocument();

    await user.click(section.getByRole("button", { name: "Check now" }));
    expect(await section.findByText("Looking for a new version…")).toBeInTheDocument();
    expect(section.getByRole("button", { name: "Check now" })).toBeDisabled();

    await play({ stage: "available", update: UPDATE, checkedAt: 1_800_000_000 });
    expect(section.getByRole("status")).toHaveTextContent("Version 2.0.0 is available");
    expect(section.getByText("Overlays open faster.")).toBeInTheDocument();
    expect(backend.callsOf("update_download")).toHaveLength(0);

    await user.click(section.getByRole("button", { name: "Download" }));
    await play({ progressPercent: 40 });
    expect(section.getByRole("progressbar", { name: "Download" })).toHaveValue(40);

    await play({ stage: "ready", progressPercent: null });
    await user.click(section.getByRole("button", { name: "Restart and install" }));
    const dialog = within(await screen.findByRole("dialog"));
    expect(backend.callsOf("update_install")).toHaveLength(0);
    await user.click(dialog.getByRole("button", { name: "Restart and install" }));
    expect(backend.callsOf("update_install")).toHaveLength(1);
    expect(await section.findByText("Installing the update…")).toBeInTheDocument();
  });

  it("says that there is nothing newer, and when it looked", async () => {
    const { section } = await openSettings({ updates: { checkedAt: 1_800_000_000 } });
    expect(await section.findByText("You have the newest version")).toBeInTheDocument();
    expect(section.getByText(/Last checked on .*2027/)).toBeInTheDocument();
  });

  it.each([
    ["offline", /could not be reached.*internet connection/],
    ["badAnswer", /does not understand/],
    ["notGenuine", /could not be confirmed as genuine.*Nothing was installed/],
    ["installFailed", /still have the version from before/],
  ] as const)("explains %s and lets the user try again", async (problem, text) => {
    const { section, play } = await openSettings();
    await play({ problem });
    expect(await section.findByRole("alert")).toHaveTextContent(text);
    expect(section.getByRole("button", { name: "Check now" })).toBeEnabled();
  });

  it("offers nothing that goes online while the switch is off", async () => {
    const { user, backend, section, play } = await openSettings();
    await play({ stage: "available", update: UPDATE });
    await user.click(section.getByRole("switch", { name: "Check for updates" }));

    expect(await section.findByText("The app does not look for updates")).toBeInTheDocument();
    expect(section.queryByRole("button")).toBeNull();
    expect(backend.settings().checkForUpdates).toBe(false);
  });

  it("still installs what is already downloaded with the switch off", async () => {
    const { section } = await openSettings({
      settings: { checkForUpdates: false },
      updates: { stage: "ready", update: UPDATE },
    });
    expect(await section.findByRole("button", { name: "Restart and install" })).toBeInTheDocument();
  });

  it("says so in a build without an update server", async () => {
    const { section } = await openSettings({ updates: { supported: false } });
    expect(await section.findByText(/never goes online/)).toBeInTheDocument();
    expect(section.queryByRole("button")).toBeNull();
  });

  it("reports a request that was refused", async () => {
    const { user, backend, section } = await openSettings();
    backend.failNext("update_check", { code: "updatesOff", message: "It is switched off." });
    await user.click(await section.findByRole("button", { name: "Check now" }));
    expect(await screen.findByText("It is switched off.")).toBeInTheDocument();
  });
});

describe("Update banner", () => {
  it("offers a new version on every screen until it is put off", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/");
    await screen.findByText("Version 0.1.0");
    expect(screen.queryByRole("region", { name: "App update" })).toBeNull();

    await act(() => backend.setUpdates({ stage: "available", update: UPDATE }));
    const banner = await screen.findByRole("region", { name: "App update" });
    expect(banner).toHaveTextContent("Version 2.0.0 is available.");
    await user.click(within(banner).getByRole("button", { name: "Later" }));
    expect(screen.queryByRole("region", { name: "App update" })).toBeNull();

    // The user downloads it from the settings after all: that is news.
    await act(() => backend.setUpdates({ stage: "ready" }));
    expect(await screen.findByRole("region", { name: "App update" })).toHaveTextContent(
      "ready to install",
    );
  });

  it("warns about the overlays that an installation closes", async () => {
    mockBackend({
      overlays: [makeOverlayInfo("One", 1), makeOverlayInfo("Two", 2)],
      updates: { stage: "ready", update: UPDATE },
    });
    const { user } = renderApp("/");
    await screen.findByText("Two");
    await user.click(await screen.findByRole("button", { name: "Restart and install" }));
    expect(await screen.findByRole("dialog")).toHaveAccessibleDescription(
      /closes the 2 overlays you have open/,
    );
  });

  it("comes back to say that the download failed, also when it was hidden", async () => {
    const backend = mockBackend({ updates: { stage: "available", update: UPDATE } });
    const { user } = renderApp("/");
    await user.click(await screen.findByRole("button", { name: "Download" }));
    await user.click(await screen.findByRole("button", { name: "Hide" }));
    expect(screen.queryByRole("region", { name: "App update" })).toBeNull();

    await act(() => backend.setUpdates({ stage: "available", problem: "notGenuine" }));
    const banner = await screen.findByRole("region", { name: "App update" });
    expect(banner).toHaveTextContent(/could not be confirmed as genuine/);
    expect(within(banner).getByRole("button", { name: "Download" })).toBeEnabled();
    await user.click(within(banner).getByRole("button", { name: "Later" }));
    expect(screen.queryByRole("region", { name: "App update" })).toBeNull();
  });

  it("says when the app lost its place on the disk, though nothing is on offer", async () => {
    const backend = mockBackend({ updates: { stage: "ready", update: UPDATE } });
    renderApp("/");
    await screen.findByRole("button", { name: "Restart and install" });
    await act(() => backend.setUpdates({ stage: "idle", update: null, problem: "appDisplaced" }));
    const banner = await screen.findByRole("region", { name: "App update" });
    expect(banner).toHaveTextContent(/previous version.*move it to Applications/);
    expect(within(banner).queryByRole("button", { name: "Restart and install" })).toBeNull();
  });

  it("stays away from the live preview of the capture screen", async () => {
    mockBackend({ updates: { stage: "ready", update: UPDATE } });
    const { user } = renderApp("/capture");
    await screen.findByRole("radio", { name: /Terminal/ });
    expect(screen.queryByRole("region", { name: "App update" })).toBeNull();
    await user.click(screen.getByRole("link", { name: "Home" }));
    expect(await screen.findByRole("region", { name: "App update" })).toBeInTheDocument();
  });

  it("does not repeat what the settings screen says", async () => {
    mockBackend({ updates: { stage: "available", update: UPDATE } });
    renderApp("/settings");
    await screen.findByText("Version 2.0.0 is available");
    expect(screen.queryByRole("region", { name: "App update" })).toBeNull();
  });
});

describe("The first start after an update", () => {
  it("says that it worked", async () => {
    mockBackend({ updates: { updatedFrom: "0.0.9" } });
    renderApp();
    expect(await screen.findByText("The app was updated")).toBeInTheDocument();
  });

  it("says that it did not", async () => {
    mockBackend({ updates: { problem: "installFailed" } });
    renderApp();
    expect(await screen.findByText("The update was not installed")).toBeInTheDocument();
  });
});
