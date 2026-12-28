import { mockIPC } from "@tauri-apps/api/mocks";
import { waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { latestOnly } from "@/lib/latestOnly";
import {
  APP_INFO,
  makeLayout,
  makeOverlayInfo,
  makeSavedLayout,
  mockBackend,
  renderApp,
} from "@/test/render";
import { useAppInfoStore } from "./appInfo";
import { useCaptureStore } from "./capture";
import { restoreNotes, useLayoutsStore } from "./layouts";
import { OVERLAY_NAME_MAX_LENGTH, useOverlaysStore } from "./overlays";
import {
  APPEARANCE_HINT_KEY,
  DEFAULT_SETTINGS,
  readAppearanceHint,
  useSettingsStore,
} from "./settings";
import { defaultBindings, findConflict, useShortcutsStore } from "./shortcuts";
import { useStorageStore } from "./storage";
import { useToastsStore } from "./toasts";

describe("overlays store", () => {
  it("asks the engine to change one overlay and shows what the engine reports", async () => {
    const backend = mockBackend();
    renderApp();
    const store = useOverlaysStore.getState();
    const first = await store.create({ target: { kind: "window", id: 101 } });
    const second = await store.create({ target: { kind: "window", id: 103 } });

    expect(await store.update(second.id, { opacityPercent: 40 })).toBe(true);

    await waitFor(() => {
      const [a, b] = useOverlaysStore.getState().overlays;
      expect(a?.config.opacityPercent).toBe(100);
      expect(b?.config.opacityPercent).toBe(40);
    });
    expect(backend.callsOf("overlay_update")).toEqual([
      { id: second.id, patch: { opacityPercent: 40 } },
    ]);
    expect(first.id).not.toBe(second.id);
  });

  it("tells the user when a change is refused, and drops an overlay that is gone", async () => {
    const backend = mockBackend();
    useOverlaysStore.setState({ overlays: [makeOverlayInfo("Gone", 9)] });

    expect(await useOverlaysStore.getState().update(9, { visible: false })).toBe(false);

    expect(backend.callsOf("overlay_update")).toHaveLength(1);
    expect(useOverlaysStore.getState().overlays).toEqual([]);
    expect(useToastsStore.getState().toasts[0]).toMatchObject({
      tone: "error",
      description: "That overlay no longer exists.",
    });
  });

  it("duplicates an overlay with its settings, moved a little, under a new id", async () => {
    const backend = mockBackend();
    const store = useOverlaysStore.getState();
    const original = await store.create({
      target: { kind: "monitor", id: 2 },
      crop: { x: 10, y: 20, width: 300, height: 200 },
      name: "First",
      opacityPercent: 60,
      clickThrough: true,
    });
    store.replaceAll(backend.overlays());

    const copyId = await store.duplicate(original.id);

    expect(copyId).not.toBe(original.id);
    const copy = backend.overlays().find((overlay) => overlay.id === copyId);
    expect(copy?.config).toMatchObject({
      name: "First copy",
      crop: { x: 10, y: 20, width: 300, height: 200 },
      opacityPercent: 60,
      clickThrough: true,
      frame: { x: original.config.frame.x + 32, y: original.config.frame.y + 32 },
    });
  });

  it("keeps a duplicate's name inside the engine's limit", async () => {
    const backend = mockBackend();
    const store = useOverlaysStore.getState();
    const original = await store.create({
      target: { kind: "window", id: 101 },
      name: "n".repeat(OVERLAY_NAME_MAX_LENGTH),
    });
    store.replaceAll(backend.overlays());

    const copyId = await store.duplicate(original.id);

    const name = backend.overlays().find((overlay) => overlay.id === copyId)?.config.name ?? "";
    expect(name).toHaveLength(OVERLAY_NAME_MAX_LENGTH);
    expect(name.endsWith(" copy")).toBe(true);
  });

  it("ignores a duplicate request for an overlay that is gone", async () => {
    const backend = mockBackend();
    expect(await useOverlaysStore.getState().duplicate(404)).toBeUndefined();
    expect(backend.callsOf("overlay_create")).toEqual([]);
  });

  it("removes an overlay, and takes one that is already gone as removed", async () => {
    const backend = mockBackend();
    const store = useOverlaysStore.getState();
    const overlay = await store.create({ target: { kind: "window", id: 101 } });
    store.replaceAll([...backend.overlays(), makeOverlayInfo("Gone", 77)]);

    expect(await store.remove(overlay.id)).toBe(true);
    expect(backend.overlays()).toEqual([]);

    expect(await store.remove(77)).toBe(true);
    expect(useOverlaysStore.getState().overlays.map((entry) => entry.id)).not.toContain(77);
    expect(useToastsStore.getState().toasts).toEqual([]);
  });

  it("says so when an overlay cannot be removed", async () => {
    const backend = mockBackend();
    const overlay = await useOverlaysStore
      .getState()
      .create({ target: { kind: "window", id: 101 } });
    backend.failNext("overlay_close", { code: "internal", message: "The overlay is busy." });

    expect(await useOverlaysStore.getState().remove(overlay.id)).toBe(false);
    expect(useToastsStore.getState().toasts[0]).toMatchObject({
      tone: "error",
      description: "The overlay is busy.",
    });
  });
});

describe("layouts store", () => {
  it("shows the layouts the native side has and follows its changes", async () => {
    const backend = mockBackend({
      overlays: [makeOverlayInfo("One", 1), makeOverlayInfo("Two", 2)],
      layouts: [makeSavedLayout({ id: 7, name: "Old" })],
    });
    renderApp();
    const names = () => useLayoutsStore.getState().layouts.map((layout) => layout.name);
    await waitFor(() => expect(names()).toEqual(["Old"]));

    const store = useLayoutsStore.getState();
    await store.save("New", [1, 2]);
    expect(names()).toEqual(["Old", "New"]);
    const id = useLayoutsStore.getState().layouts[1]?.id ?? 0;
    expect(useLayoutsStore.getState().layouts[1]?.overlayCount).toBe(2);

    await store.rename(id, "Renamed");
    expect(names()).toEqual(["Old", "Renamed"]);
    expect(await store.update(id, [2])).toBe(true);
    expect(backend.layouts()[1]?.items.map((item) => item.config.name)).toEqual(["Two"]);

    expect(await store.move(id, -1)).toBe(true);
    expect(names()).toEqual(["Renamed", "Old"]);
    // Nowhere to go: nothing is asked of the native side.
    expect(await store.move(id, -1)).toBe(false);
    expect(backend.callsOf("layouts_reorder")).toEqual([{ ids: [id, 7] }]);

    expect(await store.remove(id)).toBe(true);
    expect(names()).toEqual(["Old"]);
  });

  it("tells the user when a change fails", async () => {
    mockBackend();
    const store = useLayoutsStore.getState();

    expect(await store.remove(5)).toBe(false);
    expect(await store.update(5, [])).toBe(false);
    expect(await store.restore(makeLayout({ id: 5 }), false)).toBe(false);

    expect(useToastsStore.getState().toasts.map((toast) => toast.description)).toEqual([
      "That layout no longer exists.",
      "That layout no longer exists.",
      "That layout no longer exists.",
    ]);
  });

  it("says so when the saved layouts cannot be read", async () => {
    const backend = mockBackend();
    backend.failNext("layouts_list", { code: "storage", message: "Could not access." });
    const stop = useLayoutsStore.getState().follow();

    await waitFor(() =>
      expect(useToastsStore.getState().toasts[0]?.title).toBe(
        "The saved layouts could not be read",
      ),
    );
    stop();
  });

  it("tells the user once that the last layout was left closed", async () => {
    mockBackend({ layoutsLeftClosed: true });
    useLayoutsStore.getState().follow()();
    await waitFor(() =>
      expect(useToastsStore.getState().toasts[0]?.title).toBe("Your last layout was left closed"),
    );
    useLayoutsStore.getState().follow()();
    await Promise.resolve();
    expect(useToastsStore.getState().toasts).toHaveLength(1);
  });

  it("words what came of a restored layout", () => {
    const fine = { connected: 2, waiting: 0, failed: 0, shortcutsLost: 0 };
    expect(restoreNotes(fine)).toBe("");
    expect(restoreNotes({ ...fine, waiting: 1, failed: 2, shortcutsLost: 1 })).toBe(
      "1 overlay waits for its window or display. You can choose it under Overlays. " +
        "2 overlays could not be opened. 1 overlay lost a shortcut that is in use now.",
    );
  });
});

describe("settings store", () => {
  it("shows the stored settings once they are loaded", async () => {
    mockBackend({ settings: { appearance: "dark", resolutionScalePercent: 50 } });

    await useSettingsStore.getState().load();

    expect(useSettingsStore.getState()).toMatchObject({
      status: "ready",
      settings: { ...DEFAULT_SETTINGS, appearance: "dark", resolutionScalePercent: 50 },
    });
  });

  it("shows a change at once and saves only what changed", async () => {
    const backend = mockBackend();
    const release = backend.hold("settings_update");

    const saving = useSettingsStore.getState().update({ adaptiveRefresh: false });
    expect(useSettingsStore.getState().settings.adaptiveRefresh).toBe(false);
    release();
    await saving;

    expect(backend.callsOf("settings_update")).toEqual([{ patch: { adaptiveRefresh: false } }]);
    expect(backend.settings().adaptiveRefresh).toBe(false);
    expect(localStorage.getItem("ulo.settings")).toBeNull();
  });

  it("goes back to the stored values and says so when saving fails", async () => {
    const backend = mockBackend();
    await useSettingsStore.getState().load();
    backend.failNext("settings_update", { code: "storage", message: "disk full" });

    await useSettingsStore.getState().update({ closeToTray: false });

    expect(useSettingsStore.getState().settings.closeToTray).toBe(true);
    expect(useToastsStore.getState().toasts[0]).toMatchObject({
      tone: "error",
      title: "The setting could not be saved",
      description: "The change could not be saved to disk.",
    });
  });

  it("saves one change at a time, in order, and merges what arrives meanwhile", async () => {
    const backend = mockBackend();
    const release = backend.hold("settings_update");
    const store = useSettingsStore.getState();

    const first = store.update({ snapDistancePx: 20 });
    void store.update({ snapDistancePx: 30 });
    void store.update({ snapDistancePx: 40, snappingEnabled: false });
    expect(useSettingsStore.getState().settings.snapDistancePx).toBe(40);
    release();
    expect(await first).toBe(true);

    expect(backend.callsOf("settings_update")).toEqual([
      { patch: { snapDistancePx: 20 } },
      { patch: { snapDistancePx: 40, snappingEnabled: false } },
    ]);
    expect(backend.settings()).toMatchObject({ snapDistancePx: 40, snappingEnabled: false });
    expect(useSettingsStore.getState().settings.snapDistancePx).toBe(40);
  });

  it("keeps a reset and the changes around it in the order they were made", async () => {
    const backend = mockBackend({ settings: { closeToTray: false } });
    const release = backend.hold("settings_update");
    const store = useSettingsStore.getState();

    void store.update({ snapDistancePx: 20 });
    void store.reset();
    const last = store.update({ checkForUpdates: false });
    release();
    await last;

    expect(backend.calls.map((call) => call.command)).toEqual([
      "settings_update",
      "settings_reset",
      "settings_update",
    ]);
    expect(backend.settings()).toEqual({ ...DEFAULT_SETTINGS, checkForUpdates: false });
    expect(useSettingsStore.getState().settings).toEqual(backend.settings());
  });

  it("keeps the defaults and reports an error when the settings cannot be read", async () => {
    const backend = mockBackend();
    backend.failNext("settings_get", { code: "storage", message: "unreadable" });

    await useSettingsStore.getState().load();
    expect(useSettingsStore.getState()).toMatchObject({
      status: "error",
      settings: DEFAULT_SETTINGS,
    });

    await useSettingsStore.getState().load();
    expect(useSettingsStore.getState().status).toBe("ready");
  });

  it("remembers only the appearance in the webview, for the first paint", async () => {
    mockBackend();
    await useSettingsStore.getState().update({ appearance: "dark" });
    expect(localStorage.getItem(APPEARANCE_HINT_KEY)).toBe("dark");
    expect(readAppearanceHint()).toBe("dark");

    localStorage.setItem(APPEARANCE_HINT_KEY, "{not a choice");
    expect(readAppearanceHint()).toBe("system");
  });

  it("resets through the native side", async () => {
    const backend = mockBackend({ settings: { snapDistancePx: 40 } });
    await useSettingsStore.getState().load();

    await useSettingsStore.getState().reset();

    expect(backend.callsOf("settings_reset")).toHaveLength(1);
    expect(useSettingsStore.getState().settings).toEqual(DEFAULT_SETTINGS);
  });
});

describe("latestOnly", () => {
  it("sends one value at a time and always ends on the newest", async () => {
    const sent: number[] = [];
    let release: () => void = () => {};
    const send = latestOnly(async (value: number) => {
      sent.push(value);
      await new Promise<void>((resolve) => {
        release = resolve;
      });
    });

    const done = send(1);
    void send(2);
    void send(3);
    expect(sent).toEqual([1]);
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(sent).toEqual([1, 3]);
    release();
    await done;

    await Promise.all([send(4), Promise.resolve().then(() => release())]);
    expect(sent).toEqual([1, 3, 4]);
  });

  it("goes on after a failed send", async () => {
    const sent: number[] = [];
    const send = latestOnly(async (value: number) => {
      sent.push(value);
      if (value === 1) throw new Error("refused");
    });
    await Promise.all([send(1), send(2)]);
    expect(sent).toEqual([1, 2]);
  });
});

describe("capture store", () => {
  it("lists the sources and reads the capture status with them", async () => {
    mockBackend();
    await useCaptureStore.getState().refreshSources();

    const state = useCaptureStore.getState();
    expect(state.sourcesState).toEqual({ status: "ready" });
    expect(state.sources.windows).toHaveLength(3);
    expect(state.status?.permission).toBe("granted");
  });

  it("keeps the reason when the list is refused", async () => {
    mockBackend({ permission: "denied", appInfo: { platform: "macos" } });
    await useCaptureStore.getState().refreshSources();

    expect(useCaptureStore.getState().sourcesState).toMatchObject({
      status: "error",
      code: "permissionDenied",
    });
    expect(useCaptureStore.getState().status?.permission).toBe("denied");
  });

  it("lets a slow earlier answer not replace a newer list", async () => {
    const backend = mockBackend();
    const release = backend.hold("sources_list");
    const first = useCaptureStore.getState().refreshSources();
    const second = useCaptureStore.getState().refreshSources();
    release();
    await Promise.all([first, second]);
    expect(useCaptureStore.getState().sourcesState).toEqual({ status: "ready" });
  });

  it("notes a permission that is still refused after asking", async () => {
    mockBackend({ permission: "denied" });
    await useCaptureStore.getState().requestPermission();
    expect(useCaptureStore.getState().permissionRefused).toBe(true);
  });

  it("lists the sources after the permission was given", async () => {
    mockBackend({ permission: "denied", permissionAfterRequest: "granted" });
    await useCaptureStore.getState().requestPermission();
    expect(useCaptureStore.getState()).toMatchObject({
      permissionRefused: false,
      sourcesState: { status: "ready" },
    });
  });
});

describe("storage store", () => {
  it("records that a recovery was read", async () => {
    const backend = mockBackend({
      storage: { health: "recoveredFromCorruption", persistent: true },
    });
    await useStorageStore.getState().load();
    expect(useStorageStore.getState().status?.health).toBe("recoveredFromCorruption");

    await useStorageStore.getState().acknowledgeRecovery();

    expect(backend.callsOf("storage_acknowledge_recovery")).toHaveLength(1);
    expect(useStorageStore.getState().status).toEqual({ health: "ok", persistent: true });
  });
});

describe("shortcuts store", () => {
  it("gives every default action a different shortcut", () => {
    const shortcuts = Object.values(defaultBindings());
    expect(new Set(shortcuts).size).toBe(shortcuts.length);
  });

  it("finds the action that already uses a shortcut", () => {
    const bindings = defaultBindings();
    const taken = bindings.toggleAll ?? "";
    expect(findConflict(bindings, taken, "newCapture")).toBe("toggleAll");
    expect(findConflict(bindings, taken, "toggleAll")).toBeUndefined();
    expect(findConflict(bindings, "Ctrl+F1", "newCapture")).toBeUndefined();
  });

  it("has the defaults the native side has", () => {
    // Pinned on both sides: `ulo_core::shortcuts` tests the same five.
    expect(defaultBindings()).toEqual({
      emergency: "Ctrl+Alt+Shift+Backspace",
      toggleAll: "Ctrl+Alt+Shift+H",
      newCapture: "Ctrl+Alt+Shift+N",
      toggleClickThrough: "Ctrl+Alt+Shift+T",
      toggleFreeze: "Ctrl+Alt+Shift+F",
    });
  });

  it("assigns, clears, takes over and resets outside the desktop app", async () => {
    const store = useShortcutsStore.getState();
    await store.assign("newCapture", "Ctrl+F1");
    await store.assign("toggleAll", null);
    await store.assign("toggleFreeze", "Ctrl+F1", true);
    expect(useShortcutsStore.getState().bindings).toMatchObject({
      newCapture: null,
      toggleAll: null,
      toggleFreeze: "Ctrl+F1",
    });

    await store.resetAll();
    expect(useShortcutsStore.getState().bindings).toEqual(defaultBindings());
    expect(store.follow()).toBeTypeOf("function");
  });

  it("takes the list of the native side as it is", () => {
    useShortcutsStore.getState().replaceAll([
      {
        action: "emergency",
        accelerator: "F9",
        defaultAccelerator: "Ctrl+Alt+Shift+Backspace",
        status: "unavailable",
      },
      { action: "toggleAll", accelerator: null, defaultAccelerator: "F1", status: "off" },
      {
        action: "overlay:3:toggle",
        accelerator: "Alt+3",
        defaultAccelerator: null,
        status: "active",
      },
    ]);
    const { bindings, statuses } = useShortcutsStore.getState();
    expect(bindings).toEqual({ emergency: "F9", toggleAll: null, "overlay:3:toggle": "Alt+3" });
    expect(statuses).toEqual({
      emergency: "unavailable",
      toggleAll: "off",
      "overlay:3:toggle": "active",
    });
  });
});

describe("toasts store", () => {
  it("keeps only the three newest messages", () => {
    const { show } = useToastsStore.getState();
    for (const title of ["one", "two", "three", "four"]) show({ title });
    expect(useToastsStore.getState().toasts.map((toast) => toast.title)).toEqual([
      "two",
      "three",
      "four",
    ]);
  });
});

describe("app info store", () => {
  it("asks the native side once, however often it is loaded", async () => {
    let calls = 0;
    mockIPC(() => {
      calls += 1;
      return APP_INFO;
    });

    await Promise.all([useAppInfoStore.getState().load(), useAppInfoStore.getState().load()]);
    await useAppInfoStore.getState().load();

    expect(calls).toBe(1);
    expect(useAppInfoStore.getState().state).toEqual({ status: "ready", info: APP_INFO });
  });

  it("keeps the native error message, and can retry", async () => {
    mockIPC(() => {
      throw { code: "storage", message: "Could not read the settings database." };
    });
    await useAppInfoStore.getState().load();
    expect(useAppInfoStore.getState().state).toEqual({
      status: "error",
      message: "Could not read the settings database.",
    });

    mockIPC(() => APP_INFO);
    await useAppInfoStore.getState().load();
    expect(useAppInfoStore.getState().state.status).toBe("ready");
  });
});
