import { mockIPC } from "@tauri-apps/api/mocks";
import { describe, expect, it } from "vitest";
import { DEFAULT_SETTINGS } from "@/ipc/models";
import { APP_INFO, makeOverlay } from "@/test/render";
import { useAppInfoStore } from "./appInfo";
import { useLayoutsStore } from "./layouts";
import { useOverlaysStore } from "./overlays";
import { SETTINGS_STORAGE_KEY, useSettingsStore } from "./settings";
import { defaultBindings, findConflict, useShortcutsStore } from "./shortcuts";
import { useToastsStore } from "./toasts";

describe("overlays store", () => {
  it("updates one overlay and leaves the others", () => {
    const store = useOverlaysStore.getState();
    store.replaceAll([makeOverlay({ id: "a" }), makeOverlay({ id: "b" })]);

    store.update("b", { opacity: 40 });

    const [a, b] = useOverlaysStore.getState().overlays;
    expect(a?.opacity).toBe(100);
    expect(b?.opacity).toBe(40);
  });

  it("duplicates an overlay right after the original, with a new id", () => {
    const store = useOverlaysStore.getState();
    store.replaceAll([makeOverlay({ id: "a", name: "First" }), makeOverlay({ id: "b" })]);

    const copyId = store.duplicate("a");

    const { overlays } = useOverlaysStore.getState();
    expect(overlays.map((overlay) => overlay.id)).toEqual(["a", copyId, "b"]);
    expect(overlays[1]?.name).toBe("First copy");
    expect(copyId).not.toBe("a");
  });

  it("ignores a duplicate request for an overlay that is gone", () => {
    expect(useOverlaysStore.getState().duplicate("missing")).toBeUndefined();
    expect(useOverlaysStore.getState().overlays).toEqual([]);
  });

  it("removes an overlay", () => {
    const store = useOverlaysStore.getState();
    store.replaceAll([makeOverlay({ id: "a" }), makeOverlay({ id: "b" })]);
    store.remove("a");
    expect(useOverlaysStore.getState().overlays.map((overlay) => overlay.id)).toEqual(["b"]);
  });
});

describe("layouts store", () => {
  it("puts a new layout first, renames and removes it", () => {
    const store = useLayoutsStore.getState();
    store.save("Old", 1);
    const id = store.save("New", 3);
    expect(useLayoutsStore.getState().layouts.map((layout) => layout.name)).toEqual(["New", "Old"]);

    store.rename(id, "Renamed");
    expect(useLayoutsStore.getState().layouts[0]).toMatchObject({
      name: "Renamed",
      overlayCount: 3,
    });

    store.remove(id);
    expect(useLayoutsStore.getState().layouts.map((layout) => layout.name)).toEqual(["Old"]);
  });
});

describe("settings store", () => {
  it("saves changes so they survive a restart", () => {
    useSettingsStore.getState().update({ theme: "dark", captureScale: 50 });

    const saved = JSON.parse(localStorage.getItem(SETTINGS_STORAGE_KEY) ?? "{}");
    expect(saved.state.settings).toMatchObject({ theme: "dark", captureScale: 50 });
  });

  it("fills settings missing from older saved data with defaults", async () => {
    localStorage.setItem(
      SETTINGS_STORAGE_KEY,
      JSON.stringify({ state: { settings: { theme: "light" } }, version: 0 }),
    );

    await useSettingsStore.persist.rehydrate();

    expect(useSettingsStore.getState().settings).toEqual({ ...DEFAULT_SETTINGS, theme: "light" });
  });

  it("falls back to defaults when the saved data is damaged", async () => {
    localStorage.setItem(SETTINGS_STORAGE_KEY, "{not json");

    await useSettingsStore.persist.rehydrate();

    expect(useSettingsStore.getState().settings).toEqual(DEFAULT_SETTINGS);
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
