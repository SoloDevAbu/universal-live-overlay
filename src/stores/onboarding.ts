/**
 * Whether the introduction is on screen, and how far the user is in it.
 *
 * The native side remembers whether it was finished. The webview keeps a hint
 * of that, so somebody who has used the app before never waits for the answer,
 * and the step, so that the restart macOS asks for after a permission was
 * given continues where the user was.
 */
import { create } from "zustand";
import { finishOnboarding, isOnboardingNeeded } from "@/ipc/commands";

export const INTRODUCED_HINT_KEY = "ulo.introduced";
export const STEP_KEY = "ulo.introduction-step";

export const INTRODUCTION_STEPS = ["welcome", "permission", "wayOut", "choices"] as const;
export type IntroductionStep = (typeof INTRODUCTION_STEPS)[number];

/** Storage of the webview. Without it the introduction still works. */
function remember(key: string, value: string | null) {
  try {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // Only hints are kept here.
  }
}

function recall(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

interface OnboardingStore {
  /** "unknown" until the native side has answered; nothing is shown meanwhile. */
  state: "unknown" | "needed" | "done";
  step: IntroductionStep;
  /** Called once before the first paint. */
  prepare: () => void;
  load: () => Promise<void>;
  goTo: (step: IntroductionStep) => void;
  /** Ends the introduction, finished or skipped. */
  finish: () => void;
  /** Shows it from the beginning, for a user who asks for it. */
  showAgain: () => void;
}

export const useOnboardingStore = create<OnboardingStore>()((set, get) => ({
  state: "done",
  step: "welcome",
  prepare: () => {
    // Outside the desktop app there is nobody to ask.
    const known = recall(INTRODUCED_HINT_KEY) !== null || !("__TAURI_INTERNALS__" in window);
    set({ state: known ? "done" : "unknown" });
  },
  load: async () => {
    let needed = false;
    try {
      needed = await isOnboardingNeeded();
    } catch {
      // Without an answer the app opens as usual.
    }
    // Asked for by hand in the meantime: that is newer.
    if (get().state === "needed") return;
    if (needed) {
      const saved = recall(STEP_KEY);
      const step = INTRODUCTION_STEPS.find((candidate) => candidate === saved) ?? "welcome";
      set({ state: "needed", step });
    } else {
      remember(INTRODUCED_HINT_KEY, "1");
      set({ state: "done" });
    }
  },
  goTo: (step) => {
    remember(STEP_KEY, step);
    set({ step });
  },
  finish: () => {
    remember(INTRODUCED_HINT_KEY, "1");
    remember(STEP_KEY, null);
    set({ state: "done" });
    finishOnboarding().catch(() => {
      // The next start shows it once more, which does no harm.
    });
  },
  showAgain: () => {
    remember(STEP_KEY, null);
    set({ state: "needed", step: "welcome" });
  },
}));
