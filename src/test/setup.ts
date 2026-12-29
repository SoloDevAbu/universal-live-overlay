import "@testing-library/jest-dom/vitest";
import { clearMocks } from "@tauri-apps/api/mocks";
import { cleanup } from "@testing-library/react";
import { afterEach, beforeEach } from "vitest";
import { useAgentsStore } from "@/stores/agents";
import { useAppInfoStore } from "@/stores/appInfo";
import { useCaptureStore } from "@/stores/capture";
import { useLayoutsStore } from "@/stores/layouts";
import { useLicenseStore } from "@/stores/license";
import { INTRODUCED_HINT_KEY, useOnboardingStore } from "@/stores/onboarding";
import { useOverlaysStore } from "@/stores/overlays";
import { useSettingsStore } from "@/stores/settings";
import { useShortcutsStore } from "@/stores/shortcuts";
import { useStorageStore } from "@/stores/storage";
import { useToastsStore } from "@/stores/toasts";
import { useUpdatesStore } from "@/stores/updates";

// Browser APIs the UI primitives use and jsdom does not have.
class ResizeObserverStub {
  observe() {}
  unobserve() {}
  disconnect() {}
}
globalThis.ResizeObserver ??= ResizeObserverStub;
Element.prototype.scrollIntoView ??= () => {};
Element.prototype.hasPointerCapture ??= () => false;
Element.prototype.setPointerCapture ??= () => {};
Element.prototype.releasePointerCapture ??= () => {};

const STORES = [
  useAgentsStore,
  useAppInfoStore,
  useCaptureStore,
  useLayoutsStore,
  useLicenseStore,
  useOnboardingStore,
  useOverlaysStore,
  useSettingsStore,
  useShortcutsStore,
  useStorageStore,
  useToastsStore,
  useUpdatesStore,
];

// Somebody who has used the app before. Tests of the introduction remove it.
beforeEach(() => {
  localStorage.setItem(INTRODUCED_HINT_KEY, "1");
});

afterEach(() => {
  cleanup();
  clearMocks();
  // clearMocks leaves an empty shell behind, which stores take for the desktop app.
  delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  // Stores are module singletons: put each back so tests cannot affect one another.
  for (const store of STORES) {
    (store as { setState: (state: unknown, replace: true) => void }).setState(
      store.getInitialState(),
      true,
    );
  }
  localStorage.clear();
  sessionStorage.clear();
  document.documentElement.removeAttribute("data-theme");
});
