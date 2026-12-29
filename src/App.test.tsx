import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "./App";
import { WindowErrorBoundary } from "./app/ErrorBoundary";
import { APP_ROUTES } from "./app/routes";
import { useLayoutsStore } from "./stores/layouts";
import { useOverlaysStore } from "./stores/overlays";
import { useShortcutsStore } from "./stores/shortcuts";
import { APP_INFO, makeLayout, makeOverlayInfo, mockAppInfo, renderApp } from "./test/render";

const HEADINGS = [
  "Home",
  "New capture",
  "Overlays",
  "Saved layouts",
  "Keyboard shortcuts",
  "AI agents",
  "Settings",
];

afterEach(() => {
  window.location.hash = "";
});

describe("navigation", () => {
  it("offers the seven screens in the main navigation", () => {
    mockAppInfo();
    renderApp();

    const nav = screen.getByRole("navigation", { name: "Main" });
    const links = Array.from(nav.querySelectorAll("a")).map((link) => link.textContent);
    expect(links).toEqual(APP_ROUTES.map((route) => route.label));
  });

  it("opens each screen from its link and marks it as current", async () => {
    mockAppInfo();
    const { user } = renderApp();

    for (const [index, route] of APP_ROUTES.entries()) {
      const link = screen.getByRole("link", { name: route.label });
      await user.click(link);

      expect(screen.getByRole("heading", { level: 1, name: HEADINGS[index] })).toBeInTheDocument();
      expect(link).toHaveAttribute("aria-current", "page");
      expect(screen.getAllByRole("link", { current: "page" })).toHaveLength(1);
    }
  });

  it("moves focus to the new screen's heading and names the window after it", async () => {
    mockAppInfo();
    const { user } = renderApp();
    expect(document.title).toBe("Home · Universal Live Overlay");

    await user.click(screen.getByRole("link", { name: "Settings" }));

    expect(screen.getByRole("heading", { level: 1, name: "Settings" })).toHaveFocus();
    expect(document.title).toBe("Settings · Universal Live Overlay");
  });

  it("can be operated with the keyboard alone", async () => {
    mockAppInfo();
    const { user } = renderApp();

    await user.tab();
    expect(screen.getByRole("button", { name: "Skip to content" })).toHaveFocus();
    await user.tab();
    expect(screen.getByRole("link", { name: "Home" })).toHaveFocus();
    await user.tab();
    await user.tab();
    expect(screen.getByRole("link", { name: "Overlays" })).toHaveFocus();
    await user.keyboard("{Enter}");

    expect(screen.getByRole("heading", { level: 1, name: "Overlays" })).toBeInTheDocument();
  });

  it("lets the keyboard skip the navigation", async () => {
    mockAppInfo();
    const { user } = renderApp("/settings");

    await user.tab();
    await user.keyboard("{Enter}");

    expect(screen.getByRole("heading", { level: 1, name: "Settings" })).toHaveFocus();
  });

  it("opens screens with Control and a digit", async () => {
    mockAppInfo();
    const { user } = renderApp();

    for (const [index, heading] of HEADINGS.entries()) {
      await user.keyboard(`{Control>}${index + 1}{/Control}`);
      expect(screen.getByRole("heading", { level: 1, name: heading })).toBeInTheDocument();
    }
    expect(screen.getByRole("link", { name: "Settings" })).toHaveAttribute(
      "aria-keyshortcuts",
      "Control+7",
    );
  });

  it("ignores digits pressed with other modifiers, and digits past the last screen", async () => {
    mockAppInfo();
    const { user } = renderApp();

    await user.keyboard("3");
    await user.keyboard("{Control>}{Shift>}3{/Shift}{/Control}");
    await user.keyboard("{Control>}9{/Control}");

    expect(screen.getByRole("heading", { level: 1, name: "Home" })).toBeInTheDocument();
  });

  it("leaves Control and a digit to an open dialog", async () => {
    mockAppInfo();
    useLayoutsStore.setState({ layouts: [makeLayout({ name: "Coding" })] });
    const { user } = renderApp("/layouts");
    await user.click(screen.getByRole("button", { name: "Rename Coding" }));
    await user.type(screen.getByRole("textbox", { name: "Name" }), " at night");

    await user.keyboard("{Control>}6{/Control}");

    // The screen behind a modal dialog is hidden from assistive technology.
    expect(
      screen.getByRole("heading", { level: 1, name: "Saved layouts", hidden: true }),
    ).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Name" })).toHaveValue("Coding at night");
  });

  it("opens the screen the native side asks for", async () => {
    mockAppInfo();
    renderApp("/settings");
    await waitFor(() => expect(document.title).toContain("Settings"));

    // What the tray's "New capture" and its shortcut send.
    await emit("app:navigate", "/capture");
    expect(await screen.findByRole("heading", { level: 1, name: "New capture" })).toHaveFocus();

    await emit("app:navigate", "/no-such-screen");
    expect(screen.getByRole("heading", { level: 1, name: "New capture" })).toBeInTheDocument();
  });

  it("lets Control and a digit be recorded as a shortcut", async () => {
    // Saving goes to the native side, which answers with every shortcut.
    mockIPC(
      (command, args) => {
        if (command === "app_info") return APP_INFO;
        if (command === "shortcuts_list") return [];
        if (command === "shortcuts_set_recording") return null;
        if (command === "shortcut_set") {
          const { action, accelerator } = args as { action: string; accelerator: string };
          return [{ action, accelerator, defaultAccelerator: null, status: "active" }];
        }
        throw new Error(`unexpected command: ${command}`);
      },
      { shouldMockEvents: true },
    );
    const { user } = renderApp("/shortcuts");
    await user.click(screen.getByRole("button", { name: "Change shortcut for New capture" }));

    await user.keyboard("{Control>}1{/Control}");

    expect(screen.getByRole("textbox", { name: "New shortcut" })).toHaveTextContent(
      "Control plus 1",
    );
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(useShortcutsStore.getState().bindings.newCapture).toBe("Ctrl+1"));
    expect(
      screen.getByRole("heading", { level: 1, name: "Keyboard shortcuts" }),
    ).toBeInTheDocument();
  });

  it("sends an unknown address to Home", () => {
    mockAppInfo();
    renderApp("/no-such-screen");
    expect(screen.getByRole("heading", { level: 1, name: "Home" })).toBeInTheDocument();
  });

  it("shows the app version once the native side has answered", async () => {
    mockAppInfo();
    renderApp();
    expect(await screen.findByText("Version 0.1.0")).toBeInTheDocument();
  });
});

describe("native events", () => {
  it("replaces the overlay list when the native side reports a change", async () => {
    mockAppInfo();
    renderApp();
    const { emit } = await import("@tauri-apps/api/event");
    await screen.findByText("Version 0.1.0");

    // The payload is what the engine sends, not the screens' own shape.
    await emit("overlays:changed", [makeOverlayInfo("From the engine")]);
    expect(useOverlaysStore.getState().overlays).toHaveLength(1);

    expect(await screen.findByText("From the engine")).toBeInTheDocument();
  });

  it("asks for the overlays that already exist when it starts", async () => {
    mockIPC(
      (command) => {
        if (command === "overlay_list") return [makeOverlayInfo("Already open")];
        throw new Error(`unexpected command: ${command}`);
      },
      { shouldMockEvents: true },
    );
    renderApp();

    expect(await screen.findByText("Already open")).toBeInTheDocument();
  });

  it("keeps a reported change over an older answer to its first question", async () => {
    let answer: (overlays: unknown) => void = () => {};
    mockIPC(
      (command) => {
        if (command === "overlay_list") return new Promise((resolve) => (answer = resolve));
        throw new Error(`unexpected command: ${command}`);
      },
      { shouldMockEvents: true },
    );
    renderApp();
    const { emit } = await import("@tauri-apps/api/event");
    // Listening starts asynchronously: wait until the event is heard.
    await waitFor(async () => {
      await emit("overlays:changed", [makeOverlayInfo("Newer")]);
      expect(useOverlaysStore.getState().overlays).toHaveLength(1);
    });

    answer([makeOverlayInfo("Older"), makeOverlayInfo("Older too")]);
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(useOverlaysStore.getState().overlays.map((overlay) => overlay.config.name)).toEqual([
      "Newer",
    ]);
  });
});

describe("error boundary", () => {
  it("contains a crashing screen, keeps navigation working and can retry", async () => {
    mockAppInfo();
    // React reports the caught error to the console: keep the test output clean.
    vi.spyOn(console, "error").mockImplementation(() => {});
    // A layout whose name is not a string makes the Home screen throw while rendering.
    useLayoutsStore.setState({
      layouts: [makeLayout({ name: Symbol("bad") as unknown as string })],
    });
    const { user } = renderApp();

    expect(screen.getByRole("alert")).toHaveTextContent("This screen ran into a problem");
    expect(screen.getByRole("navigation", { name: "Main" })).toBeInTheDocument();

    useLayoutsStore.setState({ layouts: [] });
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(screen.getByRole("heading", { level: 1, name: "Home" })).toBeInTheDocument();
  });

  it("clears the error when another screen is opened", async () => {
    mockAppInfo();
    vi.spyOn(console, "error").mockImplementation(() => {});
    useLayoutsStore.setState({
      layouts: [makeLayout({ name: Symbol("bad") as unknown as string })],
    });
    const { user } = renderApp();
    expect(screen.getByRole("alert")).toBeInTheDocument();

    await user.click(screen.getByRole("link", { name: "Settings" }));

    expect(screen.getByRole("heading", { level: 1, name: "Settings" })).toBeInTheDocument();
    expect(screen.queryByText("This screen ran into a problem")).not.toBeInTheDocument();
  });
});

function Broken(): never {
  throw new Error("Secret window title");
}

describe("window error boundary", () => {
  it("offers to load the window again when everything around the screens fails", () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    render(
      <WindowErrorBoundary>
        <Broken />
      </WindowErrorBoundary>,
    );

    expect(screen.getByRole("alert")).toHaveTextContent("Your overlays keep running");
    expect(screen.getByRole("alert")).not.toHaveTextContent("Secret");
    expect(screen.getByRole("button", { name: "Load again" })).toBeEnabled();
  });
});

describe("App", () => {
  it("starts on Home and follows the address", async () => {
    mockAppInfo();
    const user = userEvent.setup();
    render(<App />);
    expect(screen.getByRole("heading", { level: 1, name: "Home" })).toBeInTheDocument();

    await user.click(screen.getByRole("link", { name: "Saved layouts" }));

    expect(window.location.hash).toBe("#/layouts");
  });
});
