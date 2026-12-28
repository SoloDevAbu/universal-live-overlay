import { screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { type FakeBackend, SAMPLE_SOURCES } from "@/dev/fakeBackend";
import type { OverlayInfo } from "@/ipc/commands";
import { makeOverlayInfo, mockBackend, renderApp } from "@/test/render";

function seedOverlays(): OverlayInfo[] {
  const region = makeOverlayInfo("Build output", 2, { kind: "monitor", id: 2 });
  const lost = makeOverlayInfo("Stock chart", 3, { kind: "monitor", id: 2 });
  return [
    makeOverlayInfo("Tutorial video", 1),
    {
      ...region,
      config: {
        ...region.config,
        crop: { x: 0, y: 760, width: 960, height: 320 },
        opacityPercent: 80,
      },
    },
    { ...lost, state: "sourceLost", lostReason: "sourceClosed", sourceSize: null },
  ];
}

/** The app on the overlay manager with three overlays, once they are listed. */
async function open(options: Parameters<typeof mockBackend>[0] = {}) {
  const backend = mockBackend({ overlays: seedOverlays(), ...options });
  const view = renderApp("/overlays");
  await screen.findByRole("tab", { name: /Tutorial video/ });
  return { backend, ...view };
}

const config = (backend: FakeBackend, id: number) =>
  backend.overlays().find((candidate) => candidate.id === id)?.config;

describe("Overlay manager", () => {
  it("offers a new capture when there are no overlays", async () => {
    mockBackend();
    const { user } = renderApp("/overlays");

    expect(screen.getByText("No overlays yet")).toBeInTheDocument();
    await user.click(within(screen.getByRole("main")).getByRole("link", { name: "New capture" }));

    expect(screen.getByRole("heading", { level: 1, name: "New capture" })).toBeInTheDocument();
  });

  it("lists overlays as tabs and shows the first one's settings", async () => {
    await open();

    const tabs = within(screen.getByRole("tablist", { name: "Overlays" })).getAllByRole("tab");
    expect(tabs.map((tab) => tab.textContent)).toEqual([
      expect.stringContaining("Tutorial videoWindowLive"),
      expect.stringContaining("Build outputScreen regionLive"),
      expect.stringContaining("Stock chartMonitorSource lost"),
    ]);
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");
    const panel = within(screen.getByRole("tabpanel"));
    expect(panel.getByRole("textbox", { name: "Name" })).toHaveValue("Tutorial video");
    expect(panel.getByText("Browser")).toBeInTheDocument();
  });

  it("switches overlays with the arrow keys", async () => {
    const { user } = await open();

    screen.getByRole("tab", { name: /Tutorial video/ }).focus();
    await user.keyboard("{ArrowDown}");

    expect(screen.getByRole("tab", { name: /Build output/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("slider", { name: "Opacity" })).toHaveAttribute("aria-valuenow", "80");
    expect(screen.getByText("Display 2, 960 × 320")).toBeInTheDocument();
  });

  it("changes opacity, always-on-top, click-through and refresh rate through the engine", async () => {
    const { user, backend } = await open();

    const slider = screen.getByRole("slider", { name: "Opacity" });
    slider.focus();
    await user.keyboard("{ArrowLeft}{ArrowLeft}");
    await waitFor(() => expect(config(backend, 1)?.opacityPercent).toBe(90));
    await user.keyboard("{Home}");
    await waitFor(() => expect(config(backend, 1)?.opacityPercent).toBe(10));
    await waitFor(() => expect(slider).toHaveAttribute("aria-valuenow", "10"));

    await user.click(screen.getByRole("switch", { name: "Always on top" }));
    await waitFor(() => expect(config(backend, 1)?.alwaysOnTop).toBe(false));

    const clickThrough = screen.getByRole("switch", { name: "Click-through" });
    expect(clickThrough).toHaveAccessibleDescription(/emergency shortcut/);
    await user.click(clickThrough);
    await waitFor(() => expect(clickThrough).toBeChecked());

    await user.click(screen.getByRole("combobox", { name: "Refresh rate" }));
    await user.click(await screen.findByRole("option", { name: "60 FPS" }));
    await waitFor(() => expect(config(backend, 1)?.refreshRate).toBe("fps60"));

    // The other overlays are untouched.
    expect(config(backend, 2)).toMatchObject({
      opacityPercent: 80,
      clickThrough: false,
      refreshRate: "fps30",
    });
  });

  it("offers the pointer and screen sharing choices only where the system has them", async () => {
    const { user, backend } = await open();

    await user.click(await screen.findByRole("switch", { name: "Show the mouse pointer" }));
    await waitFor(() => expect(config(backend, 1)?.showCursor).toBe(false));
    const sharing = screen.getByRole("switch", { name: "Hide from screen sharing" });
    expect(sharing).toHaveAccessibleDescription(/every overlay is hidden from screen sharing/);
    await user.click(sharing);
    await waitFor(() => expect(config(backend, 1)?.excludeFromCapture).toBe(true));
  });

  it("leaves out what the system cannot do", async () => {
    await open({
      appInfo: { platform: "macos" },
      capture: { canHideCursor: false, canExcludeFromCapture: false },
    });
    await screen.findByRole("switch", { name: "Click-through" });
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(screen.queryByRole("switch", { name: "Show the mouse pointer" })).toBeNull();
    expect(screen.queryByRole("switch", { name: "Hide from screen sharing" })).toBeNull();
  });

  it("freezes and resumes, hides and shows", async () => {
    const { user, backend } = await open();
    const state = () => backend.overlays()[0]?.state;

    await user.click(screen.getByRole("button", { name: "Freeze" }));
    await user.click(await screen.findByRole("button", { name: "Resume" }));
    await screen.findByRole("button", { name: "Freeze" });
    expect(backend.callsOf("overlay_update")).toEqual([
      { id: 1, patch: { frozen: true } },
      { id: 1, patch: { frozen: false } },
    ]);

    await user.click(screen.getByRole("button", { name: "Hide" }));
    const show = await screen.findByRole("button", { name: "Show" });
    expect(state()).toBe("hidden");
    expect(screen.getByRole("button", { name: "Freeze" })).toBeDisabled();
    await user.click(show);
    await screen.findByRole("button", { name: "Hide" });
    expect(state()).toBe("live");
  });

  it("renames on Enter and refuses an empty name", async () => {
    const { user, backend } = await open();
    const name = screen.getByRole("textbox", { name: "Name" });

    await user.clear(name);
    expect(name).toBeInvalid();
    expect(screen.getByRole("alert")).toHaveTextContent("Enter a name.");
    await user.tab();
    expect(name).toHaveValue("Tutorial video");
    expect(backend.callsOf("overlay_update")).toEqual([]);

    await user.clear(name);
    await user.type(name, "  Lecture  {Enter}");
    expect(await screen.findByRole("tab", { name: /Lecture/ })).toBeInTheDocument();
    expect(config(backend, 1)?.name).toBe("Lecture");
  });

  it("puts the old name back when the engine refuses the new one", async () => {
    const { user, backend } = await open();
    backend.failNext("overlay_update", {
      code: "invalidInput",
      message: "The name is not allowed.",
    });
    const name = screen.getByRole("textbox", { name: "Name" });

    await user.clear(name);
    await user.type(name, "Lecture{Enter}");

    expect(await screen.findByText("The name is not allowed.")).toBeInTheDocument();
    await waitFor(() => expect(name).toHaveValue("Tutorial video"));
  });

  it("duplicates an overlay and selects the copy", async () => {
    const { user, backend } = await open();

    await user.click(screen.getByRole("button", { name: "Duplicate" }));

    const copy = await screen.findByRole("tab", { name: /Tutorial video copy/ });
    expect(backend.overlays().map((item) => item.config.name)).toEqual([
      "Tutorial video",
      "Build output",
      "Stock chart",
      "Tutorial video copy",
    ]);
    await waitFor(() => expect(copy).toHaveAttribute("aria-selected", "true"));
    expect(screen.getByRole("textbox", { name: "Name" })).toHaveValue("Tutorial video copy");
    // The pressed button was replaced with the panel: focus moves to the copy's tab.
    expect(copy).toHaveFocus();
  });

  it("asks before removing, and keeps the overlay on Cancel", async () => {
    const { user, backend } = await open();

    await user.click(screen.getByRole("button", { name: "Remove" }));
    const dialog = screen.getByRole("dialog", { name: 'Remove "Tutorial video"?' });
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(backend.overlays()).toHaveLength(3);

    await user.click(screen.getByRole("button", { name: "Remove" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Remove" }));

    expect(await screen.findByText("Overlay removed")).toBeInTheDocument();
    expect(backend.overlays().map((item) => item.id)).toEqual([2, 3]);
    expect(screen.getByRole("textbox", { name: "Name" })).toHaveValue("Build output");
    // Focus is not lost with the removed overlay.
    await waitFor(() => expect(document.body).not.toHaveFocus());
  });

  it("explains a lost source and reconnects it", async () => {
    const { user, backend } = await open();

    await user.click(screen.getByRole("tab", { name: /Stock chart/ }));

    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent("The source is no longer available");
    expect(alert).toHaveTextContent("The window was closed or the display was disconnected.");
    expect(screen.getByRole("button", { name: "Freeze" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Duplicate" })).toBeDisabled();

    await user.click(within(alert).getByRole("button", { name: "Reconnect" }));

    expect(await screen.findByText("Reconnected")).toBeInTheDocument();
    expect(backend.callsOf("overlay_reconnect")).toEqual([{ id: 3, target: null }]);
    await waitFor(() => expect(screen.queryByText("The source is no longer available")).toBeNull());
    expect(screen.getByRole("button", { name: "Freeze" })).toBeEnabled();
  });

  it("asks which window it is when the source is not found beyond doubt", async () => {
    const { user, backend } = await open();
    await backend.loseSource(1);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("It reconnects by itself once its source is back");

    await user.click(within(alert).getByRole("button", { name: "Reconnect" }));
    const dialog = await screen.findByRole("dialog", { name: "Choose the window" });
    expect(dialog).toHaveAccessibleDescription(/"Tutorial video" showed Browser/);
    // Nothing is the likely one, so nothing is presented as such.
    const list = await within(dialog).findByRole("list", { name: "Other windows" });
    expect(within(dialog).queryByRole("list", { name: "Most likely" })).toBeNull();
    expect(within(list).getAllByRole("listitem")).toHaveLength(3);

    await user.click(within(list).getByRole("button", { name: "Use Project notes" }));

    expect(await screen.findByText("Reconnected")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(backend.callsOf("overlay_reconnect")).toEqual([
      { id: 1, target: null },
      { id: 1, target: { kind: "window", id: 101 } },
    ]);
    expect(config(backend, 1)?.source.label).toBe("Project notes");
  });

  it("lists windows of the same application first", async () => {
    const [video] = seedOverlays();
    if (!video) throw new Error("no overlay");
    video.config.source = { ...video.config.source, label: "Old notes", stableKey: "editor" };
    const { user, backend } = await open({ overlays: [video] });
    await backend.loseSource(1);
    await user.click(await screen.findByRole("button", { name: "Reconnect" }));

    const likely = await screen.findByRole("list", { name: "Most likely" });
    expect(within(likely).getAllByRole("listitem")).toHaveLength(1);
    expect(likely).toHaveTextContent("Project notesText editor");
  });

  it("keeps the choice open when the chosen window is gone, and can look again", async () => {
    const { user, backend } = await open();
    await backend.loseSource(1);
    await user.click(await screen.findByRole("button", { name: "Reconnect" }));
    const use = await screen.findByRole("button", { name: "Use Terminal" });
    backend.setSources({ monitors: [], windows: [] });

    await user.click(use);

    expect(
      await screen.findByText("That window or display is no longer there."),
    ).toBeInTheDocument();
    expect(await screen.findByText(/No windows are open/)).toBeInTheDocument();

    backend.setSources(SAMPLE_SOURCES);
    await user.click(screen.getByRole("button", { name: "Look again" }));
    await user.click(await screen.findByRole("button", { name: "Use Terminal" }));
    expect(await screen.findByText("Reconnected")).toBeInTheDocument();
  });

  it("closes the choice when the app finds the source by itself", async () => {
    const { user, backend } = await open();
    await backend.loseSource(1);
    await user.click(await screen.findByRole("button", { name: "Reconnect" }));
    await screen.findByRole("dialog", { name: "Choose the window" });

    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("overlay_reconnect", { id: 1, target: { kind: "window", id: 101 } });

    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("reports a reconnection that fails for another reason", async () => {
    const { user, backend } = await open();
    await user.click(screen.getByRole("tab", { name: /Stock chart/ }));
    backend.failNext("overlay_reconnect", { code: "sourceRefused", message: "Refused." });

    await user.click(screen.getByRole("button", { name: "Reconnect" }));

    expect(await screen.findByText("The overlay could not be reconnected")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("button", { name: "Reconnect" })).toBeEnabled();
  });

  it("lets a frozen overlay that lost its source go on, and does not promise to reconnect it", async () => {
    const [video] = seedOverlays();
    if (!video) throw new Error("no overlay");
    const { user, backend } = await open({ overlays: [{ ...video, frozen: true }] });
    await backend.loseSource(1);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Reconnect it when the source is back.");

    await user.click(screen.getByRole("button", { name: "Resume" }));
    await waitFor(() => expect(alert).toHaveTextContent("It reconnects by itself"));
  });

  it("shows a source that is lost while the screen is open", async () => {
    const { backend } = await open();
    await backend.loseSource(1);
    expect(await screen.findByText("The source is no longer available")).toBeInTheDocument();
  });

  it("falls back to the first overlay when the selected one is closed elsewhere", async () => {
    const { user } = await open();
    await user.click(screen.getByRole("tab", { name: /Build output/ }));

    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("overlay_close", { id: 2 });

    await waitFor(() =>
      expect(screen.getByRole("textbox", { name: "Name" })).toHaveValue("Tutorial video"),
    );
  });
});
