/** What the screens show and allow in the free version. */
import { emit } from "@tauri-apps/api/event";
import { screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useLicenseStore } from "@/stores/license";
import { makeOverlayInfo, mockBackend, renderApp } from "@/test/render";

const free = async (path: string, options: Parameters<typeof mockBackend>[0] = {}) => {
  const backend = mockBackend({ tier: "free", ...options });
  const view = renderApp(path);
  await waitFor(() => expect(useLicenseStore.getState().status?.tier).toBe("free"));
  return { backend, ...view };
};

const createButton = () => screen.getByRole("button", { name: "Create overlay" });

describe("New capture in the free version", () => {
  it("makes a first overlay of a window without mentioning Pro", async () => {
    const { user, backend } = await free("/capture");
    await user.click(await screen.findByRole("radio", { name: /Project notes/ }));
    expect(screen.queryByText(/unlock Pro/i)).toBeNull();
    await user.click(createButton());
    expect(await screen.findByRole("heading", { level: 1, name: "Overlays" })).toBeInTheDocument();
    expect(backend.overlays().filter((overlay) => !overlay.preview)).toHaveLength(1);
  });

  it("says before anything is chosen that a second overlay needs Pro", async () => {
    const { user } = await free("/capture", { overlays: [makeOverlayInfo()] });
    expect(await screen.findByText(/one overlay at a time/)).toBeInTheDocument();
    await user.click(await screen.findByRole("radio", { name: /Project notes/ }));
    expect(createButton()).toBeDisabled();
    await user.click(screen.getByRole("link", { name: "Unlock Pro" }));
    expect(screen.getByRole("heading", { level: 1, name: "License" })).toHaveFocus();
  });

  it("does not count the preview as an overlay", async () => {
    await free("/capture", { overlays: [{ ...makeOverlayInfo("Preview"), preview: true }] });
    await screen.findByRole("radio", { name: /Project notes/ });
    expect(screen.queryByText(/one overlay at a time/)).toBeNull();
  });

  it("offers a part of a monitor but not all of it", async () => {
    const { user } = await free("/capture?source=monitor");
    await user.click(await screen.findByRole("radio", { name: /Display 1/ }));
    expect(screen.getByText(/whole monitor is part of Pro/)).toBeInTheDocument();
    expect(createButton()).toBeDisabled();

    await user.click(screen.getByRole("checkbox", { name: "Capture only part of it" }));
    expect(screen.queryByText(/whole monitor is part of Pro/)).toBeNull();
    expect(createButton()).toBeEnabled();
  });
});

describe("Limits and the live preview", () => {
  it("counts a region that covers its monitor as the whole monitor", async () => {
    const { user } = await free("/capture?source=region");
    await user.click(await screen.findByRole("radio", { name: /Display 2/ }));
    expect(createButton()).toBeEnabled();

    const width = screen.getByRole("spinbutton", { name: "Width" });
    const height = screen.getByRole("spinbutton", { name: "Height" });
    await user.clear(width);
    await user.type(width, "1920");
    await user.clear(height);
    await user.type(height, "1080");

    expect(screen.getByText(/this region covers all of it/)).toBeInTheDocument();
    expect(createButton()).toBeDisabled();
  });

  it("moves the preview with its box when the notice above it goes away", async () => {
    let top = 150;
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(
      () => ({ left: 400, top, right: 880, bottom: top + 270, width: 480, height: 270 }) as DOMRect,
    );
    const { user, backend } = await free("/capture", { overlays: [makeOverlayInfo("Mine", 7)] });
    await user.click(await screen.findByRole("radio", { name: /Project notes/ }));
    await screen.findByText(/Live preview of/);
    const frame = () => backend.overlays().find((overlay) => overlay.preview)?.config.frame.y;
    const before = frame() ?? 0;

    // The user's overlay is closed with its own button, so no window event comes.
    top = 90;
    await emit(
      "overlays:changed",
      backend.overlays().filter((overlay) => overlay.preview),
    );

    await waitFor(() => expect(frame()).toBe(before - 60));
  });
});

describe("Overlay settings in the free version", () => {
  it("keeps the basics and links the rest to the license screen", async () => {
    const { user, backend } = await free("/overlays", { overlays: [makeOverlayInfo()] });
    await screen.findByRole("tab");

    await user.click(screen.getByRole("switch", { name: "Click-through" }));
    await waitFor(() => expect(backend.overlays()[0]?.config.clickThrough).toBe(true));
    expect(screen.getByRole("slider", { name: "Opacity" })).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Sensitive" })).toBeInTheDocument();

    expect(screen.queryByRole("slider", { name: "Magnify" })).toBeNull();
    expect(screen.queryByRole("switch", { name: "Shadow" })).toBeNull();
    expect(screen.queryByRole("button", { name: /^Reset/ })).toBeNull();
    await user.click(screen.getByRole("link", { name: "Magnify is part of Pro" }));
    expect(screen.getByRole("heading", { level: 1, name: "License" })).toBeInTheDocument();
  });

  it("lets a look from an earlier license be taken back", async () => {
    const overlay = makeOverlayInfo();
    overlay.config.style = { ...overlay.config.style, cornerRadius: 12, shadow: true };
    overlay.config.view = { ...overlay.config.view, zoomPercent: 300, panX: 200 };
    const { user, backend } = await free("/overlays", { overlays: [overlay] });

    await user.click(await screen.findByRole("button", { name: "Reset Rounded corners" }));
    await waitFor(() =>
      expect(backend.overlays()[0]?.config.style).toMatchObject({ cornerRadius: 0, shadow: true }),
    );
    await user.click(screen.getByRole("button", { name: "Reset Magnify" }));
    await waitFor(() =>
      expect(backend.overlays()[0]?.config.view).toEqual({
        fit: "contain",
        zoomPercent: 100,
        panX: 0,
        panY: 0,
      }),
    );
  });

  it("explains why a duplicate is refused", async () => {
    const { user, backend } = await free("/overlays", { overlays: [makeOverlayInfo()] });
    await user.click(await screen.findByRole("button", { name: "Duplicate" }));
    expect(await screen.findByText("The overlay could not be duplicated")).toBeInTheDocument();
    expect(screen.getByText(/one overlay at a time/)).toBeInTheDocument();
    expect(backend.overlays()).toHaveLength(1);
  });
});

describe("The other screens in the free version", () => {
  it("shows what saved layouts are instead of the screen", async () => {
    await free("/layouts");
    expect(await screen.findByText("Saved layouts are part of Pro")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Save current layout" })).toBeNull();
  });

  it("leaves layouts out of Home", async () => {
    await free("/");
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Recent layouts" })).toBeNull(),
    );
    expect(screen.getByRole("region", { name: "Active overlays" })).toBeInTheDocument();
  });

  it("locks the settings of Pro, and offers the way back to a default", async () => {
    const { user, backend } = await free("/settings", {
      settings: { restoreLastLayout: true },
    });
    for (const name of [
      "Slow down when nothing changes",
      "Capture resolution",
      "Snap while dragging",
      "Snap distance",
      "Restore the last layout",
    ]) {
      expect(await screen.findByRole("link", { name: `${name} is part of Pro` })).toBeVisible();
    }
    expect(screen.getByRole("switch", { name: "Open at login" })).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Default refresh rate" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Reset Restore the last layout" }));
    await waitFor(() => expect(backend.settings().restoreLastLayout).toBe(false));
  });

  it("keeps the emergency shortcut changeable and every shortcut removable", async () => {
    const { user, backend } = await free("/shortcuts");
    const main = within(screen.getByRole("main"));
    const rows = await main.findAllByRole("listitem");
    const row = (name: string) => {
      const found = rows.find((candidate) => candidate.textContent?.includes(name));
      if (!found) throw new Error(`no row for ${name}`);
      return within(found);
    };

    expect(row("Emergency").getByRole("button", { name: /^Change shortcut/ })).toBeEnabled();
    expect(row("New capture").queryByRole("button", { name: /^Change shortcut/ })).toBeNull();
    expect(row("New capture").getByRole("link", { name: /is part of Pro/ })).toBeInTheDocument();
    await user.click(row("New capture").getByRole("button", { name: /^Remove shortcut/ }));
    await waitFor(() =>
      expect(backend.callsOf("shortcut_set")).toEqual([
        { action: "newCapture", accelerator: null, takeOver: false },
      ]),
    );

    // A removed default can come back without Pro and without touching the others.
    await user.click(await main.findByRole("button", { name: "Reset shortcut for New capture" }));
    await waitFor(() =>
      expect(main.queryByRole("button", { name: /^Reset shortcut for/ })).toBeNull(),
    );
    expect(backend.callsOf("shortcut_reset")).toEqual([{ action: "newCapture" }]);
  });
});
