import { describe, expect, it, vi } from "vitest";
import { mockBackend } from "@/test/render";
import { PREVIEW_NAME, PreviewController, type PreviewSpec } from "./previewController";
import { closeLeftoverPreview, previewFrame } from "./useNativePreview";

const SPEC: PreviewSpec = {
  target: { kind: "window", id: 101 },
  crop: null,
  frame: { x: 10, y: 20, width: 320, height: 200 },
  visible: true,
  opacityPercent: 100,
};

function controller() {
  const hooks = { onOverlay: vi.fn(), onError: vi.fn() };
  return { hooks, preview: new PreviewController(hooks) };
}

/** Lets the controller finish what it is doing. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 10));

describe("PreviewController", () => {
  it("creates one click-through overlay and reports it", async () => {
    const backend = mockBackend();
    const { preview, hooks } = controller();

    preview.set(SPEC);
    await settle();

    expect(backend.overlays()).toHaveLength(1);
    expect(backend.overlays()[0]?.config).toMatchObject({
      name: PREVIEW_NAME,
      clickThrough: true,
      alwaysOnTop: true,
      frame: SPEC.frame,
    });
    expect(hooks.onOverlay).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ id: backend.overlays()[0]?.id }),
    );
  });

  it("sends only what changed", async () => {
    const backend = mockBackend();
    const { preview } = controller();
    preview.set(SPEC);
    await settle();

    preview.set({ ...SPEC, frame: { ...SPEC.frame, x: 50 } });
    await settle();
    preview.set({ ...SPEC, frame: { ...SPEC.frame, x: 50 }, visible: false });
    await settle();
    preview.set({ ...SPEC, frame: { ...SPEC.frame, x: 50 }, visible: false });
    await settle();
    preview.set({
      ...SPEC,
      frame: { ...SPEC.frame, x: 50 },
      visible: false,
      opacityPercent: 55,
    });
    await settle();

    expect(backend.callsOf("overlay_update").map((call) => call.patch)).toEqual([
      { frame: { ...SPEC.frame, x: 50 } },
      { visible: false },
      { opacityPercent: 55 },
    ]);
  });

  it("skips to the newest wish while the engine is busy", async () => {
    const backend = mockBackend();
    const { preview } = controller();
    preview.set(SPEC);
    await settle();
    const release = backend.hold("overlay_update");

    for (const x of [1, 2, 3, 4, 5]) preview.set({ ...SPEC, frame: { ...SPEC.frame, x } });
    release();
    await settle();

    const sent = backend
      .callsOf("overlay_update")
      .map((call) => (call.patch as { frame: { x: number } }).frame.x);
    expect(sent).toEqual([1, 5]);
    expect(backend.overlays()[0]?.config.frame.x).toBe(5);
  });

  it("closes the old preview before showing another source", async () => {
    const backend = mockBackend();
    const { preview } = controller();
    preview.set(SPEC);
    await settle();

    preview.set({ ...SPEC, target: { kind: "monitor", id: 2 } });
    await settle();

    expect(backend.overlays().map((overlay) => overlay.config.source.target)).toEqual([
      { kind: "monitor", id: 2 },
    ]);
  });

  it("closes a preview that was still being created when it was called off", async () => {
    const backend = mockBackend();
    const { preview, hooks } = controller();
    const release = backend.hold("overlay_create");

    preview.set(SPEC);
    preview.set(null);
    release();
    await settle();

    expect(backend.overlays()).toEqual([]);
    expect(hooks.onOverlay).toHaveBeenLastCalledWith(undefined);
  });

  it("reports a failure once and does not keep trying", async () => {
    const backend = mockBackend();
    const { preview, hooks } = controller();
    backend.failNext("overlay_create", { code: "sourceRefused", message: "refused" });

    preview.set(SPEC);
    await settle();

    expect(hooks.onError).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ code: "sourceRefused" }),
    );
    expect(backend.callsOf("overlay_create")).toHaveLength(1);

    // A new wish is a new try.
    preview.set(SPEC);
    await settle();
    expect(backend.overlays()).toHaveLength(1);
  });

  it("does not report a failure for a source that is no longer wanted", async () => {
    const backend = mockBackend();
    const { preview, hooks } = controller();
    const release = backend.hold("overlay_create");
    backend.failNext("overlay_create", { code: "sourceRefused", message: "refused" });

    preview.set(SPEC);
    preview.set({ ...SPEC, target: { kind: "monitor", id: 2 } });
    release();
    await settle();

    expect(hooks.onError).not.toHaveBeenCalled();
    expect(backend.overlays().map((overlay) => overlay.config.source.target.kind)).toEqual([
      "monitor",
    ]);
  });

  it("keeps the preview known as such until the engine has closed it", async () => {
    const backend = mockBackend();
    const { preview, hooks } = controller();
    preview.set(SPEC);
    await settle();
    const release = backend.hold("overlay_close");

    preview.set(null);
    await settle();
    expect(hooks.onOverlay).toHaveBeenCalledTimes(1);

    release();
    await settle();
    expect(hooks.onOverlay).toHaveBeenLastCalledWith(undefined);
    expect(backend.overlays()).toEqual([]);
  });

  it("makes a new preview when its overlay was closed behind its back", async () => {
    const backend = mockBackend();
    const { preview } = controller();
    preview.set(SPEC);
    await settle();
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("overlay_close", { id: backend.overlays()[0]?.id });

    preview.set({ ...SPEC, visible: false });
    await settle();

    expect(backend.overlays()).toHaveLength(1);
    expect(backend.overlays()[0]?.config.visible).toBe(false);
  });

  it("closes the preview and gives up when a change is refused", async () => {
    const backend = mockBackend();
    const { preview, hooks } = controller();
    preview.set(SPEC);
    await settle();
    backend.failNext("overlay_update", { code: "invalidInput", message: "too small" });

    preview.set({ ...SPEC, frame: { ...SPEC.frame, width: 40 } });
    await settle();

    expect(backend.overlays()).toEqual([]);
    expect(hooks.onError).toHaveBeenCalledTimes(1);
  });
});

describe("previewFrame", () => {
  const viewport = { width: 1000, height: 800 };
  const box = { left: 100, top: 50, right: 596, bottom: 336, width: 496, height: 286 } as DOMRect;

  it("fits the picture into the box, centred, in desktop pixels", () => {
    expect(
      previewFrame(box, viewport, { width: 1920, height: 1080 }, { x: 0, y: 0, scale: 1 }),
    ).toEqual({
      x: 108,
      y: 58,
      width: 480,
      height: 270,
    });
    // A tall picture leaves room at the sides.
    expect(
      previewFrame(box, viewport, { width: 500, height: 1000 }, { x: 0, y: 0, scale: 1 }),
    ).toEqual({
      x: 281,
      y: 58,
      width: 135,
      height: 270,
    });
  });

  it("accounts for the window's place and the display scale", () => {
    expect(
      previewFrame(box, viewport, { width: 1920, height: 1080 }, { x: 300, y: 200, scale: 2 }),
    ).toEqual({
      x: 300 + 216,
      y: 200 + 116,
      width: 960,
      height: 540,
    });
  });

  it("keeps a long thin picture at the engine's smallest overlay size", () => {
    const frame = previewFrame(
      box,
      viewport,
      { width: 1920, height: 100 },
      { x: 0, y: 0, scale: 1 },
    );
    expect(frame).toMatchObject({ width: 480, height: 32 });
  });

  it("gives no frame when the box is scrolled partly out of view or has no room", () => {
    const scale = { x: 0, y: 0, scale: 1 };
    const picture = { width: 1920, height: 1080 };
    expect(previewFrame({ ...box, top: -10 } as DOMRect, viewport, picture, scale)).toBeUndefined();
    expect(
      previewFrame({ ...box, bottom: 900 } as DOMRect, viewport, picture, scale),
    ).toBeUndefined();
    expect(
      previewFrame({ ...box, width: 40, height: 30 } as DOMRect, viewport, picture, scale),
    ).toBeUndefined();
    expect(previewFrame(box, viewport, { width: 0, height: 0 }, scale)).toBeUndefined();
  });
});

describe("closeLeftoverPreview", () => {
  it("closes the preview an earlier load of the window left behind", async () => {
    const backend = mockBackend();
    const { preview } = controller();
    preview.set(SPEC);
    await settle();
    sessionStorage.setItem("ulo.previewOverlay", String(backend.overlays()[0]?.id));

    closeLeftoverPreview();
    await settle();

    expect(backend.overlays()).toEqual([]);
    expect(sessionStorage.getItem("ulo.previewOverlay")).toBeNull();
  });

  it("does nothing when nothing was left", async () => {
    const backend = mockBackend();
    closeLeftoverPreview();
    await settle();
    expect(backend.callsOf("overlay_close")).toEqual([]);
  });
});
