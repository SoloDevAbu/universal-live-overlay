/**
 * Every screen and every dialog-like state, checked by axe for missing names,
 * wrong roles, broken references and heading order. What needs a rendered
 * page (contrast) is checked from the colour tokens in contrast.test.ts.
 */
import { screen, waitFor } from "@testing-library/react";
import axe from "axe-core";
import { beforeEach, describe, expect, it } from "vitest";
import { INTRODUCED_HINT_KEY } from "@/stores/onboarding";
import { makeOverlayInfo, makeSavedLayout, mockBackend, renderApp } from "./render";

async function expectAccessible(rules: axe.RuleObject = {}) {
  const { violations } = await axe.run(document.body, {
    // jsdom has no layout, so these two cannot be judged here.
    rules: { "color-contrast": { enabled: false }, "target-size": { enabled: false }, ...rules },
  });
  const found = violations.map(
    ({ id, help, nodes }) => `${id}: ${help}\n${nodes.map(({ html }) => `  ${html}`).join("\n")}`,
  );
  expect(found).toEqual([]);
}

const UPDATE = { version: "2.0.0", notes: "Better." };

function fullBackend(options: Parameters<typeof mockBackend>[0] = {}) {
  const lost = {
    ...makeOverlayInfo("Lost", 2),
    state: "sourceLost",
    lostReason: "sourceClosed",
    sourceSize: null,
  } as const;
  return mockBackend({
    overlays: [makeOverlayInfo("Video", 1), lost],
    layouts: [makeSavedLayout({ id: 1, name: "Coding" })],
    agents: {
      access: "on",
      paused: true,
      agents: [
        {
          id: 1,
          name: "Claude Code",
          createdAt: 1_797_758_200,
          lastSeenAt: 1_797_758_300,
          connected: true,
          mayReadTitles: true,
        },
      ],
      activity: [
        {
          id: 1,
          at: 1_797_758_300,
          agent: "Claude Code",
          deed: "createOverlay",
          subject: "Video",
          outcome: "done",
        },
      ],
    },
    ...options,
  });
}

describe("every screen has names, roles and headings in order", () => {
  it.each([
    ["/", "Home"],
    ["/capture", "New capture"],
    ["/overlays", "Overlays"],
    ["/layouts", "Saved layouts"],
    ["/shortcuts", "Keyboard shortcuts"],
    ["/agents", "AI agents"],
    ["/settings", "Settings"],
    ["/license", "License"],
  ])("%s", async (path, name) => {
    for (const tier of ["pro", "free"] as const) {
      fullBackend({ tier, updates: { stage: "available", update: UPDATE } });
      const { unmount } = renderApp(path);
      await screen.findByText("Version 0.1.0");
      await waitFor(() =>
        expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent(name),
      );
      await waitFor(() => expect(screen.queryByText("Checking…")).toBeNull());
      await expectAccessible();
      unmount();
    }
  });

  it("without the permission", async () => {
    for (const path of ["/", "/capture", "/settings"]) {
      mockBackend({ appInfo: { platform: "macos" }, permission: "denied" });
      const { unmount } = renderApp(path);
      await screen.findAllByText(/screen recording/i);
      await expectAccessible();
      unmount();
    }
  });

  it("with nothing there yet, and with everything failing", async () => {
    for (const path of ["/", "/overlays", "/layouts", "/shortcuts", "/capture"]) {
      const backend = mockBackend({ sources: { monitors: [], windows: [] } });
      const { unmount } = renderApp(path);
      await screen.findByText("Version 0.1.0");
      await expectAccessible();
      unmount();

      for (const command of ["layouts_list", "shortcuts_list", "sources_list"]) {
        backend.failNext(command, { code: "internal", message: "It failed." });
      }
      const failed = renderApp(path);
      await screen.findByText("Version 0.1.0");
      await expectAccessible();
      failed.unmount();
    }
  });
});

describe("the introduction", () => {
  beforeEach(() => localStorage.removeItem(INTRODUCED_HINT_KEY));

  it("is accessible at every step", async () => {
    mockBackend({ introduced: false, appInfo: { platform: "macos" }, permission: "denied" });
    const { user } = renderApp();
    for (const step of [1, 2, 3, 4]) {
      await screen.findByText(`Step ${step} of 4`);
      await expectAccessible();
      const next = screen.queryByRole("button", { name: "Continue" });
      if (next) await user.click(next);
    }
  });
});

describe("dialogs and menus", () => {
  it.each([
    ["/settings", "Reset settings"],
    ["/shortcuts", "Change shortcut for New capture"],
    ["/shortcuts", "Reset to defaults"],
    ["/agents", "Add an agent"],
    ["/agents", "Remove Claude Code"],
    ["/layouts", "Rename Coding"],
    ["/layouts", "Delete Coding"],
    ["/layouts", "Restore Coding"],
    ["/layouts", "Save current layout"],
  ])("%s: %s", async (path, button) => {
    fullBackend();
    const { user } = renderApp(path);
    await user.click(await screen.findByRole("button", { name: button }));
    await screen.findByRole("dialog");
    await expectAccessible();
  });

  it("a question from an agent, and the steps to connect one", async () => {
    const backend = fullBackend();
    const { user } = renderApp("/agents");
    await user.click(await screen.findByRole("button", { name: "Add an agent" }));
    await user.type(screen.getByRole("textbox", { name: "Name" }), "Second{Enter}");
    await screen.findByRole("dialog", { name: "Connect Second" });
    await expectAccessible();
    await user.click(screen.getByRole("button", { name: "Done" }));
    await backend.askForConsent({ appName: "Browser", reasons: ["clickThrough", "coverScreen"] });
    await screen.findByRole("alertdialog");
    await expectAccessible();
  });

  it("the explanation of the permission for interactive mode", async () => {
    fullBackend({ appInfo: { platform: "macos" }, inputPermission: "denied" });
    const { user } = renderApp("/overlays");
    await user.click(await screen.findByRole("switch", { name: "Interactive" }));
    await screen.findByRole("dialog");
    await expectAccessible();
    await user.click(screen.getByRole("button", { name: "Continue" }));
    await screen.findByRole("button", { name: "Open System Settings" });
    await expectAccessible();
  });

  it("the menu of a layout", async () => {
    fullBackend();
    const { user } = renderApp("/layouts");
    await user.click(await screen.findByRole("button", { name: "More actions for Coding" }));
    await screen.findByRole("menu");
    // A menu floats at the end of the document, outside every landmark. That
    // is where menus belong; focus is inside it while it is open.
    await expectAccessible({ region: { enabled: false } });
  });
});
