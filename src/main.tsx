import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { applyTheme } from "./lib/theme";
import { useOnboardingStore } from "./stores/onboarding";
import { useSettingsStore } from "./stores/settings";
import "./styles.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error("Missing #root element");
}

// Before the first paint, so a saved light or dark choice never flashes the other one.
applyTheme(useSettingsStore.getState().settings.appearance);

async function start(container: HTMLElement) {
  // Development only: "?demo" answers the commands from memory, to work on the screens in a browser.
  if (import.meta.env.DEV && new URLSearchParams(window.location.search).has("demo")) {
    const { loadDemoData } = await import("./dev/demo");
    loadDemoData();
  }
  useOnboardingStore.getState().prepare();
  createRoot(container).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}

void start(root);
