import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { ConsentRequest } from "@/ipc/bindings/ConsentRequest";
import type { CommandError, ShortcutInfo } from "@/ipc/commands";
import { useAgentsStore } from "@/stores/agents";
import { useOverlaysStore } from "@/stores/overlays";
import { defaultBindings, overlayActionId, useShortcutsStore } from "@/stores/shortcuts";
import { APP_INFO, makeOverlayInfo, mockBackend, renderApp } from "@/test/render";

const bindings = () => useShortcutsStore.getState().bindings;

/**
 * The native side of the shortcut commands, with the rules the real one
 * keeps (see `ulo_core::shortcuts`), so the screen is tested against the
 * contract and not against itself.
 */
function mockShortcuts(options: { unavailable?: string[]; refused?: string[] } = {}) {
  const defaults = defaultBindings();
  const held = new Map<string, string | null>(Object.entries(defaults));
  const calls: { command: string; args: unknown }[] = [];
  const list = (): ShortcutInfo[] =>
    [...held].map(([action, accelerator]) => {
      let status: ShortcutInfo["status"] = "active";
      if (accelerator === null) status = "off";
      else if (options.unavailable?.includes(action)) status = "unavailable";
      return { action, accelerator, defaultAccelerator: defaults[action] ?? null, status };
    });
  const fail = (code: CommandError["code"], message: string): never => {
    throw { code, message } satisfies CommandError;
  };

  mockIPC(
    (command, args) => {
      if (command === "app_info") return APP_INFO;
      calls.push({ command, args });
      if (command === "shortcuts_list") return list();
      if (command === "shortcuts_set_recording") return null;
      if (command === "shortcuts_reset_all") {
        held.clear();
        for (const [action, accelerator] of Object.entries(defaults)) held.set(action, accelerator);
        return list();
      }
      if (command === "shortcut_set") {
        const { action, accelerator, takeOver } = args as {
          action: string;
          accelerator: string | null;
          takeOver: boolean;
        };
        if (accelerator === null) {
          if (action.startsWith("overlay:")) held.delete(action);
          else held.set(action, null);
          return list();
        }
        if (options.refused?.includes(accelerator)) {
          fail("shortcutUnavailable", "The system did not accept this shortcut.");
        }
        const holder = [...held].find(([other, keys]) => other !== action && keys === accelerator);
        if (holder?.[0] === "emergency" || (holder && !takeOver)) {
          fail("shortcutTaken", "That shortcut is already used by another action.");
        }
        if (holder) held.set(holder[0], null);
        held.set(action, accelerator);
        return list();
      }
      throw new Error(`unexpected command: ${command}`);
    },
    { shouldMockEvents: true },
  );
  return { calls };
}

function row(name: string) {
  const item = screen
    .getAllByRole("listitem")
    .find((candidate) => candidate.textContent?.includes(name));
  if (!item) throw new Error(`no row for ${name}`);
  return within(item);
}

describe("Keyboard shortcuts", () => {
  it("lists every global action with its shortcut, emergency recovery first", () => {
    mockShortcuts();
    renderApp("/shortcuts");

    const rows = within(screen.getByRole("list", { name: "Global shortcuts" })).getAllByRole(
      "listitem",
    );
    expect(rows).toHaveLength(5);
    expect(rows[0]).toHaveTextContent("Emergency recovery");
    expect(rows[0]).toHaveTextContent("Control plus Alt plus Shift plus Backspace");
    expect(screen.getByText("Overlays appear here once you create them.")).toBeInTheDocument();
  });

  it("shows what the native side holds, not the built-in defaults", async () => {
    mockShortcuts();
    await useShortcutsStore.getState().assign("toggleAll", "Ctrl+F9");
    renderApp("/shortcuts");

    expect(
      await row("Hide or show all overlays").findByText("Control plus F9"),
    ).toBeInTheDocument();
  });

  it("records a new shortcut from the keyboard", async () => {
    mockShortcuts();
    const { user } = renderApp("/shortcuts");

    await user.click(screen.getByRole("button", { name: "Change shortcut for New capture" }));
    const dialog = screen.getByRole("dialog", { name: "Shortcut for New capture" });
    const field = within(dialog).getByRole("textbox", { name: "New shortcut" });
    expect(field).toHaveFocus();
    expect(within(dialog).getByRole("button", { name: "Save" })).toBeDisabled();

    // A plain letter is not enough; a modifier is needed.
    await user.keyboard("k");
    expect(within(dialog).getByRole("button", { name: "Save" })).toBeDisabled();

    await user.keyboard("{Control>}{Alt>}k{/Alt}{/Control}");
    expect(field).toHaveTextContent("Control plus Alt plus K");
    expect(field).toHaveAccessibleDescription("Press Save to use this shortcut.");
    await user.click(within(dialog).getByRole("button", { name: "Save" }));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(bindings().newCapture).toBe("Ctrl+Alt+K");
    expect(
      row("Opens the capture selector.").getByText("Control plus Alt plus K"),
    ).toBeInTheDocument();
  });

  it("leaves Tab and Escape to the dialog so the keyboard is never trapped", async () => {
    mockShortcuts();
    const { user } = renderApp("/shortcuts");
    await user.click(screen.getByRole("button", { name: "Change shortcut for New capture" }));

    await user.tab();
    expect(screen.getByRole("button", { name: "Cancel" })).toHaveFocus();
    await user.keyboard("{Escape}");

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(bindings()).toEqual(defaultBindings());
  });

  it("moves a shortcut that another action already uses", async () => {
    const { calls } = mockShortcuts();
    const { user } = renderApp("/shortcuts");
    await user.click(screen.getByRole("button", { name: "Change shortcut for New capture" }));

    await user.keyboard("{Control>}{Alt>}{Shift>}h{/Shift}{/Alt}{/Control}");
    expect(screen.getByText(/Already used by "Hide or show all overlays"/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(await row("Hide or show all overlays").findByText("Not set")).toBeInTheDocument();
    expect(bindings().newCapture).toBe("Ctrl+Alt+Shift+H");
    expect(bindings().toggleAll).toBeNull();
    // One command moves the shortcut, so it can never end up with nobody.
    expect(calls.filter((call) => call.command === "shortcut_set")).toEqual([
      {
        command: "shortcut_set",
        args: { action: "newCapture", accelerator: "Ctrl+Alt+Shift+H", takeOver: true },
      },
    ]);
  });

  it("records the app's own shortcuts, which only the native side sees", async () => {
    const { calls } = mockShortcuts();
    const recording = () =>
      calls.filter((call) => call.command === "shortcuts_set_recording").map((call) => call.args);
    const { user } = renderApp("/shortcuts");
    await user.click(screen.getByRole("button", { name: "Change shortcut for New capture" }));
    await waitFor(() => expect(recording()).toEqual([{ active: true }]));

    // The system took the key press; the native side passes it on.
    await emit("shortcuts:recorded", "Ctrl+Alt+Shift+H");
    expect(
      await screen.findByText(/Already used by "Hide or show all overlays"/),
    ).toBeInTheDocument();
    await emit("shortcuts:recorded", "Ctrl+Alt+Shift+Backspace");
    expect(await screen.findByText(/belongs to Emergency recovery/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();

    // In the background the keys must work, the emergency shortcut above all.
    fireEvent.blur(window);
    await waitFor(() => expect(recording()).toEqual([{ active: true }, { active: false }]));
    fireEvent.focus(window);
    await waitFor(() => expect(recording()).toHaveLength(3));

    // Nor may the editor hold it back under the question of an agent.
    const asked = (question: ConsentRequest | null) =>
      act(() =>
        useAgentsStore.setState({
          status: { access: "on", paused: false, agents: [], question, activity: [] },
        }),
      );
    asked({
      id: 1,
      agent: "Helper",
      deed: "closeOverlay",
      subject: null,
      newName: null,
      appName: null,
      reasons: ["closeOverlay"],
      timeoutSeconds: 50,
    });
    await waitFor(() => expect(recording().at(-1)).toEqual({ active: false }));
    asked(null);
    await waitFor(() => expect(recording().at(-1)).toEqual({ active: true }));

    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() =>
      expect(recording()).toEqual([
        { active: true },
        { active: false },
        { active: true },
        { active: false },
        { active: true },
        { active: false },
      ]),
    );
  });

  it("keeps the dialog open and says why when the system refuses the keys", async () => {
    mockShortcuts({ refused: ["Ctrl+Alt+K"] });
    const { user } = renderApp("/shortcuts");
    await user.click(screen.getByRole("button", { name: "Change shortcut for New capture" }));
    const field = screen.getByRole("textbox", { name: "New shortcut" });

    await user.keyboard("{Control>}{Alt>}k{/Alt}{/Control}");
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(field).toHaveAccessibleDescription("The system did not accept this shortcut."),
    );
    expect(bindings().newCapture).toBe(defaultBindings().newCapture);

    // Other keys clear the message and can be saved.
    field.focus();
    await user.keyboard("{Control>}{Alt>}j{/Alt}{/Control}");
    expect(field).toHaveAccessibleDescription("Press Save to use this shortcut.");
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(bindings().newCapture).toBe("Ctrl+Alt+J");
  });

  it("says so when a shortcut is held by another program", async () => {
    mockShortcuts({ unavailable: ["emergency", "toggleAll"] });
    renderApp("/shortcuts");

    expect(await row("Emergency recovery").findByText("Not working")).toBeInTheDocument();
    expect(
      row("Emergency recovery").getByText(/use Emergency recovery in the tray menu/),
    ).toBeInTheDocument();
    expect(row("Hide or show all overlays").getByText("Not working")).toBeInTheDocument();
    expect(row("New capture").queryByText("Not working")).not.toBeInTheDocument();
  });

  it("never lets another action take the emergency shortcut", async () => {
    mockShortcuts();
    const { user } = renderApp("/shortcuts");
    await user.click(screen.getByRole("button", { name: "Change shortcut for New capture" }));

    await user.keyboard("{Control>}{Alt>}{Shift>}{Backspace}{/Shift}{/Alt}{/Control}");

    expect(screen.getByText(/belongs to Emergency recovery/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(bindings()).toEqual(defaultBindings());
  });

  it("can change the emergency shortcut but not remove it", async () => {
    mockShortcuts();
    const { user } = renderApp("/shortcuts");

    expect(
      screen.queryByRole("button", { name: "Remove shortcut for Emergency recovery" }),
    ).not.toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Change shortcut for Emergency recovery" }),
    );
    // A function key needs no modifier.
    fireEvent.keyDown(screen.getByRole("textbox", { name: "New shortcut" }), { code: "F9" });
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(bindings().emergency).toBe("F9"));
  });

  it("removes a shortcut", async () => {
    mockShortcuts();
    const { user } = renderApp("/shortcuts");

    const remove = screen.getByRole("button", { name: "Remove shortcut for Freeze or resume" });
    await user.click(remove);

    await waitFor(() => expect(remove).toBeDisabled());
    expect(bindings().toggleFreeze).toBeNull();
  });

  it("gives each overlay its own shortcut row", async () => {
    mockShortcuts();
    useOverlaysStore.setState({ overlays: [{ ...makeOverlayInfo("Tutorial video"), id: 7 }] });
    const { user } = renderApp("/shortcuts");

    const list = screen.getByRole("list", { name: "Overlay shortcuts" });
    expect(within(list).getByRole("listitem")).toHaveTextContent("Tutorial video");
    expect(within(list).getByText("Not set")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Change shortcut for Tutorial video" }));
    await user.keyboard("{Control>}{Alt>}1{/Alt}{/Control}");
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(bindings()["overlay:7:toggle"]).toBe("Ctrl+Alt+1"));
    expect(overlayActionId("7")).toBe("overlay:7:toggle");
  });

  it("resets everything after confirmation", async () => {
    mockShortcuts();
    await useShortcutsStore.getState().assign("newCapture", "Ctrl+F1");
    await useShortcutsStore.getState().assign(overlayActionId("7"), "Ctrl+F2");
    const { user } = renderApp("/shortcuts");

    await user.click(screen.getByRole("button", { name: "Reset to defaults" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Reset" }));

    await waitFor(() => expect(bindings()).toEqual(defaultBindings()));
    expect(await screen.findByText("Shortcuts reset to defaults")).toBeInTheDocument();
  });

  it("says that the defaults on screen are a guess when the shortcuts cannot be read", async () => {
    mockBackend().failNext("shortcuts_list", { code: "storage", message: "Unreadable." });
    renderApp("/shortcuts");
    expect(await screen.findByRole("alert")).toHaveTextContent("Your shortcuts could not be read");
  });
});
