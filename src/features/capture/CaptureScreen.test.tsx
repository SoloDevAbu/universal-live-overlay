import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { SAMPLE_SOURCES } from "@/dev/fakeBackend";
import { emergencyRecover } from "@/ipc/commands";
import { useOverlaysStore } from "@/stores/overlays";
import { mockBackend, renderApp } from "@/test/render";
import { fitCrop } from "./CaptureScreen";
import { PREVIEW_NAME } from "./previewController";

/** Gives the preview box a place on the page, which jsdom does not lay out. */
function layOutPreviewBox(box = { left: 400, top: 100, width: 496, height: 286 }) {
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
    this: HTMLElement,
  ) {
    const rect =
      this.dataset.testid === "capture-preview" ? box : { left: 0, top: 0, width: 0, height: 0 };
    return {
      ...rect,
      x: rect.left,
      y: rect.top,
      right: rect.left + rect.width,
      bottom: rect.top + rect.height,
      toJSON: () => rect,
    };
  });
}

const windowList = () => screen.findByRole("radiogroup", { name: "Open windows" });

describe("Capture selector", () => {
  it("says so when the system cannot capture", async () => {
    const backend = mockBackend({ appInfo: { platform: "other", captureSupported: false } });
    renderApp("/capture");

    expect(
      await screen.findByText("Screen capture is not available on this system"),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Create overlay" })).not.toBeInTheDocument();
    expect(backend.callsOf("overlay_create")).toEqual([]);
  });

  it("asks for the sources when it opens and again on Refresh", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/capture");

    expect(within(await windowList()).getAllByRole("radio")).toHaveLength(3);
    expect(screen.getByRole("radio", { name: /Quarterly report\.pdf/ })).toHaveTextContent(
      "PDF reader · Minimized",
    );

    backend.setSources({ ...SAMPLE_SOURCES, windows: SAMPLE_SOURCES.windows.slice(0, 1) });
    await user.click(screen.getByRole("button", { name: "Refresh" }));

    await waitFor(async () =>
      expect(within(await windowList()).getAllByRole("radio")).toHaveLength(1),
    );
    expect(backend.callsOf("sources_list")).toHaveLength(2);
  });

  it("has an empty state for each kind of source", async () => {
    mockBackend({ sources: { monitors: [], windows: [] } });
    const { user } = renderApp("/capture");

    expect(await screen.findByText("No windows to show")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Create overlay" })).toBeDisabled();

    await user.click(screen.getByRole("radio", { name: "Monitor" }));
    expect(screen.getByText("No monitors to show")).toBeInTheDocument();
    expect(screen.getByText("Connected displays are listed here.")).toBeInTheDocument();
  });

  it("falls back to window capture for an unknown mode in the address", () => {
    mockBackend();
    renderApp("/capture?source=nonsense");
    expect(screen.getByRole("radio", { name: "Window" })).toBeChecked();
  });

  it("lists windows or monitors depending on the mode", async () => {
    mockBackend();
    const { user } = renderApp("/capture");
    await windowList();

    await user.click(screen.getByRole("radio", { name: "Screen region" }));
    const monitors = screen.getByRole("radiogroup", { name: "Monitor to select on" });
    expect(within(monitors).getAllByRole("radio")).toHaveLength(2);
    expect(within(monitors).getByRole("radio", { name: /Display 1/ })).toHaveTextContent(
      "2560 × 1440, main",
    );
  });

  it("creates an overlay from the chosen window and opens the manager", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/capture");

    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    await user.click(screen.getByRole("button", { name: "Create overlay" }));

    expect(await screen.findByRole("heading", { level: 1, name: "Overlays" })).toBeInTheDocument();
    expect(backend.callsOf("overlay_create")).toEqual([
      { request: { target: { kind: "window", id: 103 }, name: "Terminal" } },
    ]);
    expect(await screen.findByText("Overlay created")).toBeInTheDocument();
    expect(await screen.findByRole("tab", { name: /Terminal/ })).toBeInTheDocument();
  });

  it("chooses a source with the arrow keys, as one tab stop", async () => {
    mockBackend();
    const { user } = renderApp("/capture");
    const [first, second, third] = within(await windowList()).getAllByRole("radio");

    expect(first).toHaveAttribute("tabindex", "0");
    expect(second).toHaveAttribute("tabindex", "-1");

    first?.focus();
    await user.keyboard("{ArrowDown}");
    expect(second).toBeChecked();
    expect(second).toHaveFocus();

    await user.keyboard("{ArrowUp}{ArrowUp}");
    expect(third).toBeChecked();
    expect(third).toHaveFocus();
  });

  it("forgets the chosen source when the mode changes", async () => {
    mockBackend();
    const { user } = renderApp("/capture");

    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    expect(screen.getByRole("button", { name: "Create overlay" })).toBeEnabled();

    await user.click(screen.getByRole("radio", { name: "Monitor" }));
    expect(screen.getByRole("button", { name: "Create overlay" })).toBeDisabled();
  });

  it("keeps crop numbers off until asked for, and applies them to the overlay", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/capture");

    expect(screen.getByRole("spinbutton", { name: "Width" })).toBeDisabled();
    await user.click(await screen.findByRole("radio", { name: /Project notes/ }));
    expect(screen.getByRole("spinbutton", { name: "Width" })).toBeDisabled();

    await user.click(screen.getByRole("checkbox", { name: "Capture only part of it" }));
    const width = screen.getByRole("spinbutton", { name: "Width" });
    await user.clear(width);
    await user.type(width, "640");
    const left = screen.getByRole("spinbutton", { name: "Left" });
    await user.clear(left);
    await user.type(left, "100");
    await user.click(screen.getByRole("button", { name: "Create overlay" }));

    await screen.findByRole("heading", { level: 1, name: "Overlays" });
    expect(backend.callsOf("overlay_create")[0]).toEqual({
      request: {
        target: { kind: "window", id: 101 },
        crop: { x: 100, y: 0, width: 640, height: 720 },
        name: "Project notes",
      },
    });
  });

  it("keeps the crop inside the source", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/capture");

    // Terminal is 900 × 600: the starting 1280 × 720 does not fit.
    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    await user.click(screen.getByRole("checkbox", { name: "Capture only part of it" }));
    expect(screen.getByRole("spinbutton", { name: "Width" })).toHaveValue(900);
    expect(screen.getByRole("spinbutton", { name: "Height" })).toHaveValue(600);

    const top = screen.getByRole("spinbutton", { name: "Top" });
    await user.clear(top);
    await user.type(top, "5000");
    await user.tab();
    expect(top).toHaveValue(0);

    await user.click(screen.getByRole("button", { name: "Create overlay" }));
    await screen.findByRole("heading", { level: 1, name: "Overlays" });
    expect(backend.callsOf("overlay_create")[0]).toMatchObject({
      request: { crop: { x: 0, y: 0, width: 900, height: 600 } },
    });
  });

  it("keeps a typed crop when the choice passes over a smaller source", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Project notes/ }));
    await user.click(screen.getByRole("checkbox", { name: "Capture only part of it" }));
    const width = screen.getByRole("spinbutton", { name: "Width" });
    await user.clear(width);
    await user.type(width, "1200");

    // Terminal is 900 wide: on the way through it, the crop must not be cut down for good.
    await user.click(screen.getByRole("radio", { name: /Terminal/ }));
    expect(screen.getByRole("spinbutton", { name: "Width" })).toHaveValue(900);
    await user.click(screen.getByRole("radio", { name: /Project notes/ }));
    expect(screen.getByRole("spinbutton", { name: "Width" })).toHaveValue(1200);

    await user.click(screen.getByRole("button", { name: "Create overlay" }));
    await screen.findByRole("heading", { level: 1, name: "Overlays" });
    expect(backend.callsOf("overlay_create")[0]).toMatchObject({
      request: { crop: { width: 1200 } },
    });
  });

  it("names a window without a usable title after its application, and cuts long names whole", async () => {
    const [first, second] = SAMPLE_SOURCES.windows;
    if (!first || !second) throw new Error("sample windows missing");
    const backend = mockBackend({
      sources: {
        monitors: [],
        windows: [
          { ...first, title: "   " },
          { ...second, minimized: false, title: `${"n".repeat(79)}🔴 live` },
        ],
      },
    });
    const { user } = renderApp("/capture");

    await user.click(await screen.findByRole("radio", { name: "Text editor" }));
    await user.click(screen.getByRole("button", { name: "Create overlay" }));
    await screen.findByRole("heading", { level: 1, name: "Overlays" });
    await user.click(
      within(screen.getByRole("navigation")).getByRole("link", { name: "New capture" }),
    );
    await user.click(await screen.findByRole("radio", { name: /nnn/ }));
    await user.click(screen.getByRole("button", { name: "Create overlay" }));
    await waitFor(() => expect(backend.callsOf("overlay_create")).toHaveLength(2));

    const names = backend
      .callsOf("overlay_create")
      .map((call) => (call.request as { name: string }).name);
    expect(names).toEqual(["Text editor", `${"n".repeat(79)}🔴`]);
  });

  it("always asks for a region in region mode and names the overlay after it", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/capture?source=region");

    expect(screen.queryByRole("checkbox", { name: "Capture only part of it" })).toBeNull();
    await user.click(await screen.findByRole("radio", { name: /Display 2/ }));
    expect(screen.getByRole("spinbutton", { name: "Width" })).toBeEnabled();
    await user.click(screen.getByRole("button", { name: "Create overlay" }));

    await screen.findByRole("heading", { level: 1, name: "Overlays" });
    expect(backend.callsOf("overlay_create")[0]).toEqual({
      request: {
        target: { kind: "monitor", id: 2 },
        crop: { x: 0, y: 0, width: 1280, height: 720 },
        name: "Display 2 region",
      },
    });
    expect(await screen.findByRole("tab", { name: /Screen region/ })).toBeInTheDocument();
  });

  it("says that a monitor overlay keeps drawing on older Windows", async () => {
    mockBackend();
    const { user } = renderApp("/capture?source=monitor");
    expect(await screen.findByText(/before version 24H2/)).toBeInTheDocument();
    await user.click(screen.getByRole("radio", { name: "Window" }));
    expect(screen.queryByText(/before version 24H2/)).toBeNull();
  });

  it("does not say so on macOS", async () => {
    mockBackend({ appInfo: { platform: "macos" } });
    renderApp("/capture?source=monitor");
    await screen.findByRole("radiogroup", { name: "Monitors" });
    expect(screen.queryByText(/before version 24H2/)).toBeNull();
  });

  it("warns that a minimized window may stay blank", async () => {
    mockBackend();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Quarterly report/ }));
    expect(screen.getByText(/This window is minimized/)).toBeInTheDocument();
  });
});

describe("Capture selector: live preview", () => {
  it("shows the chosen source in a native overlay placed over the preview box", async () => {
    const backend = mockBackend();
    backend.window.x = 200;
    backend.window.y = 100;
    layOutPreviewBox();
    const { user } = renderApp("/capture");

    await user.click(await screen.findByRole("radio", { name: /Project notes/ }));

    expect(await screen.findByText(/Live preview of/)).toBeInTheDocument();
    const [request] = backend.callsOf("overlay_create");
    expect(request).toEqual({
      request: {
        target: { kind: "window", id: 101 },
        // 1280 × 800 fitted into the 480 × 270 inside the box's padding, centred, at the window's place.
        frame: { x: 200 + 400 + 32, y: 100 + 100 + 8, width: 432, height: 270 },
        name: PREVIEW_NAME,
        preview: true,
        opacityPercent: 100,
        clickThrough: true,
        alwaysOnTop: true,
        visible: true,
      },
    });
  });

  it("is not listed as one of the user's overlays, and closes when the screen is left", async () => {
    const backend = mockBackend();
    layOutPreviewBox();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Project notes/ }));
    await screen.findByText(/Live preview of/);
    expect(backend.overlays()).toHaveLength(1);

    await user.click(screen.getByRole("link", { name: "Home" }));

    expect(screen.getByText("No overlays yet")).toBeInTheDocument();
    await waitFor(() => expect(backend.overlays()).toEqual([]));
  });

  it("follows the crop and the choice without opening a second preview", async () => {
    const backend = mockBackend();
    layOutPreviewBox();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Project notes/ }));
    await screen.findByText(/Live preview of/);

    await user.click(screen.getByRole("checkbox", { name: "Capture only part of it" }));
    await user.click(screen.getByRole("button", { name: "Stop drawing" }));
    await waitFor(() =>
      expect(backend.overlays()[0]?.config.crop).toEqual({ x: 0, y: 0, width: 1280, height: 720 }),
    );
    expect(backend.overlays()[0]?.config.frame).toMatchObject({ width: 480, height: 270 });

    await user.click(screen.getByRole("radio", { name: /Terminal/ }));
    await waitFor(() =>
      expect(backend.overlays().map((overlay) => overlay.config.source.target.id)).toEqual([103]),
    );
  });

  it("keeps the created overlay and drops the preview", async () => {
    const backend = mockBackend();
    layOutPreviewBox();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    await screen.findByText(/Live preview of/);

    await user.click(screen.getByRole("button", { name: "Create overlay" }));

    await screen.findByRole("heading", { level: 1, name: "Overlays" });
    await waitFor(() =>
      expect(backend.overlays().map((overlay) => overlay.config.name)).toEqual(["Terminal"]),
    );
    expect(screen.getAllByRole("tab")).toHaveLength(1);
  });

  it("says why when the preview cannot be shown, and still lets the overlay be created", async () => {
    const backend = mockBackend();
    layOutPreviewBox();
    backend.failNext("overlay_create", {
      code: "sourceRefused",
      message: "The system does not allow this window or monitor to be captured.",
    });
    const { user } = renderApp("/capture");

    await user.click(await screen.findByRole("radio", { name: /Project notes/ }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The system does not allow this window or display to be captured.",
    );
    expect(screen.getByRole("button", { name: "Create overlay" })).toBeEnabled();
    expect(backend.callsOf("overlay_create")).toHaveLength(1);
  });

  it("drops the choice when the previewed source goes away", async () => {
    const backend = mockBackend();
    layOutPreviewBox();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    await screen.findByText(/Live preview of/);

    await backend.loseSource(backend.overlays()[0]?.id ?? 0);

    expect(await screen.findByText("That source is no longer available")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Create overlay" })).toBeDisabled();
    await waitFor(() => expect(backend.overlays()).toEqual([]));
    expect(backend.callsOf("sources_list")).toHaveLength(2);
  });

  it("does not open a preview where the box has no room, and says so", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    expect(await screen.findByText(/shows when this area is fully in view/)).toBeInTheDocument();
    expect(backend.callsOf("overlay_create")).toEqual([]);
  });

  it("hides the preview while the main window is in the background", async () => {
    const backend = mockBackend();
    layOutPreviewBox();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    await screen.findByText(/Live preview of/);
    const { emit } = await import("@tauri-apps/api/event");

    await emit("tauri://blur", null);
    await waitFor(() => expect(backend.overlays()[0]?.config.visible).toBe(false));
    await emit("tauri://focus", null);
    await waitFor(() => expect(backend.overlays()[0]?.config.visible).toBe(true));
  });

  it("stays away after an emergency until a source is chosen again", async () => {
    const backend = mockBackend();
    layOutPreviewBox();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    await screen.findByText(/Live preview of/);
    await waitFor(() => expect(useOverlaysStore.getState().overlays).toHaveLength(1));

    await emergencyRecover();

    expect(await screen.findByText("Select a source to preview it.")).toBeInTheDocument();
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(backend.overlays()).toEqual([]);
    expect(backend.callsOf("overlay_create")).toHaveLength(1);

    await user.click(screen.getByRole("radio", { name: /Terminal/ }));
    expect(await screen.findByText(/Live preview of/)).toBeInTheDocument();
  });

  it("follows the main window when it moves", async () => {
    const backend = mockBackend();
    layOutPreviewBox();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    await screen.findByText(/Live preview of/);
    const before = backend.overlays()[0]?.config.frame.x ?? 0;
    const { emit } = await import("@tauri-apps/api/event");

    backend.window.x += 300;
    await emit("tauri://move", { x: backend.window.x, y: backend.window.y });

    await waitFor(() => expect(backend.overlays()[0]?.config.frame.x).toBe(before + 300));
  });
});

describe("Capture selector: drawing the rectangle", () => {
  // Display 1 is 2560 x 1440. In a box of 496 x 286 with 8 to spare on each
  // side its picture is 480 x 270 from (408, 108).
  const BOX = { left: 400, top: 100, width: 496, height: 286 };
  const NUMBERS = ["Left", "Top", "Width", "Height"];
  const numbers = () =>
    NUMBERS.map((name) => Number(screen.getByRole<HTMLInputElement>("spinbutton", { name }).value));

  function drag(from: [number, number], to: [number, number]) {
    // jsdom knows no pointer that made-up events could capture.
    vi.spyOn(HTMLElement.prototype, "setPointerCapture").mockImplementation(() => {});
    const layer = screen.getByTestId("draw-crop");
    fireEvent.pointerDown(layer, { button: 0, clientX: from[0], clientY: from[1] });
    fireEvent.pointerMove(layer, { clientX: to[0], clientY: to[1] });
    fireEvent.pointerUp(layer, { clientX: to[0], clientY: to[1] });
  }

  it("shows the whole monitor to draw on, and then what was drawn", async () => {
    layOutPreviewBox(BOX);
    const backend = mockBackend();
    const { user } = renderApp("/capture?source=region");
    await user.click(await screen.findByRole("radio", { name: /Display 1/ }));

    await screen.findByTestId("draw-crop");
    const preview = () => backend.overlays().find((overlay) => overlay.preview)?.config;
    expect(preview()).toMatchObject({ opacityPercent: 55 });
    expect(preview()?.crop ?? null).toBeNull();

    drag([888, 378], [648, 243]);

    expect(numbers()).toEqual([1280, 720, 1280, 720]);
    expect(screen.queryByTestId("draw-crop")).toBeNull();
    await waitFor(() =>
      expect(preview()).toMatchObject({
        opacityPercent: 100,
        crop: { x: 1280, y: 720, width: 1280, height: 720 },
      }),
    );

    await user.click(screen.getByRole("button", { name: "Create overlay" }));
    await waitFor(() =>
      expect(backend.callsOf("overlay_create").at(-1)).toMatchObject({
        request: { crop: { x: 1280, y: 720, width: 1280, height: 720 } },
      }),
    );
  });

  it("can be drawn again, and called off without a change", async () => {
    layOutPreviewBox(BOX);
    mockBackend();
    const { user } = renderApp("/capture?source=region");
    await user.click(await screen.findByRole("radio", { name: /Display 1/ }));
    await screen.findByTestId("draw-crop");

    drag([500, 200], [502, 201]);
    expect(screen.getByTestId("draw-crop")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByTestId("draw-crop")).toBeNull();
    expect(numbers()).toEqual([0, 0, 1280, 720]);

    await user.click(screen.getByRole("button", { name: "Draw on the preview" }));
    drag([408, 108], [528, 243]);
    expect(numbers()).toEqual([0, 0, 640, 720]);
  });

  it("starts when a part of a window is asked for, and ends when numbers are typed", async () => {
    layOutPreviewBox(BOX);
    mockBackend();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    expect(screen.queryByTestId("draw-crop")).toBeNull();

    await user.click(screen.getByRole("checkbox", { name: "Capture only part of it" }));
    expect(await screen.findByTestId("draw-crop")).toBeInTheDocument();
    await user.type(screen.getByRole("spinbutton", { name: "Left" }), "1");
    expect(screen.queryByTestId("draw-crop")).toBeNull();
  });
});

describe("Capture selector: permission and failures", () => {
  it("asks for the screen recording permission and lists the sources once it is given", async () => {
    const backend = mockBackend({
      appInfo: { platform: "macos" },
      permission: "denied",
      permissionAfterRequest: "granted",
    });
    const { user } = renderApp("/capture");

    expect(await screen.findByText("Allow screen recording to continue")).toBeInTheDocument();
    expect(screen.queryByRole("radiogroup", { name: "Open windows" })).toBeNull();
    await user.click(screen.getByRole("button", { name: "Allow screen recording" }));

    expect(within(await windowList()).getAllByRole("radio")).toHaveLength(3);
    expect(backend.callsOf("capture_request_permission")).toHaveLength(1);
  });

  it("explains System Settings and the restart when the permission stays refused", async () => {
    const backend = mockBackend({ appInfo: { platform: "macos" }, permission: "denied" });
    const { user } = renderApp("/capture");

    await user.click(await screen.findByRole("button", { name: "Allow screen recording" }));

    expect(
      await screen.findByText(/only after you quit the app and open it again/),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Allow screen recording" })).toBeNull();

    backend.setPermission("granted");
    await user.click(screen.getByRole("button", { name: "Check again" }));
    expect(await windowList()).toBeInTheDocument();
    // The system's prompt is asked for once only.
    expect(backend.callsOf("capture_request_permission")).toHaveLength(1);
  });

  it("keeps the instructions and the focus while it looks again", async () => {
    const backend = mockBackend({ appInfo: { platform: "macos" }, permission: "denied" });
    renderApp("/capture");
    const restart = await screen.findByRole("button", { name: "Quit and reopen" });
    restart.focus();

    // Back from System Settings: the app looks again by itself.
    const release = backend.hold("sources_list");
    const before = backend.callsOf("sources_list").length;
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(backend.callsOf("sources_list").length).toBe(before + 1));
    expect(restart).toBeInTheDocument();
    expect(restart).toHaveFocus();
    release();
    await waitFor(() => expect(backend.callsOf("capture_status").length).toBeGreaterThan(1));
    expect(restart).toHaveFocus();
  });

  it("offers to try again when the list cannot be read", async () => {
    const backend = mockBackend();
    backend.failNext("sources_list", {
      code: "internal",
      message: "The capture engine did not answer.",
    });
    const { user } = renderApp("/capture");

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The capture engine did not answer.",
    );
    await user.click(screen.getByRole("button", { name: "Try again" }));

    expect(await windowList()).toBeInTheDocument();
  });

  it("stays on the screen and rereads the list when the source has gone", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    backend.failNext("overlay_create", {
      code: "sourceUnavailable",
      message: "This window or monitor is no longer available.",
    });

    await user.click(screen.getByRole("button", { name: "Create overlay" }));

    expect(await screen.findByText("The overlay could not be created")).toBeInTheDocument();
    expect(screen.getByText("That window or display is no longer there.")).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1, name: "New capture" })).toBeInTheDocument();
    await waitFor(() => expect(backend.callsOf("sources_list")).toHaveLength(2));
    expect(screen.getByRole("button", { name: "Create overlay" })).toBeDisabled();
  });

  it("can be tried again after a failure that is not about the source", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/capture");
    await user.click(await screen.findByRole("radio", { name: /Terminal/ }));
    backend.failNext("overlay_create", {
      code: "internal",
      message: "The capture engine did not answer.",
    });

    await user.click(screen.getByRole("button", { name: "Create overlay" }));
    expect(await screen.findByText("The capture engine did not answer.")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Create overlay" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Overlays" })).toBeInTheDocument();
  });
});

describe("fitCrop", () => {
  it("moves and shrinks a crop as little as needed", () => {
    const source = { width: 1000, height: 500 };
    expect(fitCrop({ x: 10, y: 20, width: 300, height: 200 }, source)).toEqual({
      x: 10,
      y: 20,
      width: 300,
      height: 200,
    });
    expect(fitCrop({ x: 900, y: 450, width: 300, height: 200 }, source)).toEqual({
      x: 700,
      y: 300,
      width: 300,
      height: 200,
    });
    expect(fitCrop({ x: 0, y: 0, width: 4000, height: 1 }, source)).toEqual({
      x: 0,
      y: 0,
      width: 1000,
      height: 16,
    });
  });
});
