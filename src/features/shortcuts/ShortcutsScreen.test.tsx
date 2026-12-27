import { fireEvent, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useOverlaysStore } from "@/stores/overlays";
import { defaultBindings, overlayActionId, useShortcutsStore } from "@/stores/shortcuts";
import { makeOverlayInfo, mockAppInfo, renderApp } from "@/test/render";

const bindings = () => useShortcutsStore.getState().bindings;

function row(name: string) {
  const item = screen
    .getAllByRole("listitem")
    .find((candidate) => candidate.textContent?.includes(name));
  if (!item) throw new Error(`no row for ${name}`);
  return within(item);
}

describe("Keyboard shortcuts", () => {
  it("lists every global action with its shortcut, emergency recovery first", () => {
    mockAppInfo();
    renderApp("/shortcuts");

    const rows = within(screen.getByRole("list", { name: "Global shortcuts" })).getAllByRole(
      "listitem",
    );
    expect(rows).toHaveLength(5);
    expect(rows[0]).toHaveTextContent("Emergency recovery");
    expect(rows[0]).toHaveTextContent("Control plus Alt plus Shift plus Backspace");
    expect(screen.getByText("Overlays appear here once you create them.")).toBeInTheDocument();
  });

  it("records a new shortcut from the keyboard", async () => {
    mockAppInfo();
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

    expect(bindings().newCapture).toBe("Ctrl+Alt+K");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("leaves Tab and Escape to the dialog so the keyboard is never trapped", async () => {
    mockAppInfo();
    const { user } = renderApp("/shortcuts");
    await user.click(screen.getByRole("button", { name: "Change shortcut for New capture" }));

    await user.tab();
    expect(screen.getByRole("button", { name: "Cancel" })).toHaveFocus();
    await user.keyboard("{Escape}");

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(bindings()).toEqual(defaultBindings());
  });

  it("moves a shortcut that another action already uses", async () => {
    mockAppInfo();
    const { user } = renderApp("/shortcuts");
    await user.click(screen.getByRole("button", { name: "Change shortcut for New capture" }));

    await user.keyboard("{Control>}{Alt>}{Shift>}h{/Shift}{/Alt}{/Control}");
    expect(screen.getByText(/Already used by "Hide or show all overlays"/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(bindings().newCapture).toBe("Ctrl+Alt+Shift+H");
    expect(bindings().toggleAll).toBeNull();
    expect(row("Hide or show all overlays").getByText("Not set")).toBeInTheDocument();
  });

  it("never lets another action take the emergency shortcut", async () => {
    mockAppInfo();
    const { user } = renderApp("/shortcuts");
    await user.click(screen.getByRole("button", { name: "Change shortcut for New capture" }));

    await user.keyboard("{Control>}{Alt>}{Shift>}{Backspace}{/Shift}{/Alt}{/Control}");

    expect(screen.getByText(/belongs to Emergency recovery/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(bindings()).toEqual(defaultBindings());
  });

  it("can change the emergency shortcut but not remove it", async () => {
    mockAppInfo();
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
    expect(bindings().emergency).toBe("F9");
  });

  it("removes a shortcut", async () => {
    mockAppInfo();
    const { user } = renderApp("/shortcuts");

    const remove = screen.getByRole("button", { name: "Remove shortcut for Freeze or resume" });
    await user.click(remove);

    expect(bindings().toggleFreeze).toBeNull();
    expect(remove).toBeDisabled();
  });

  it("gives each overlay its own shortcut row", async () => {
    mockAppInfo();
    useOverlaysStore.setState({ overlays: [{ ...makeOverlayInfo("Tutorial video"), id: 7 }] });
    const { user } = renderApp("/shortcuts");

    const list = screen.getByRole("list", { name: "Overlay shortcuts" });
    expect(within(list).getByRole("listitem")).toHaveTextContent("Tutorial video");
    expect(within(list).getByText("Not set")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Change shortcut for Tutorial video" }));
    await user.keyboard("{Control>}{Alt>}1{/Alt}{/Control}");
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(bindings()[overlayActionId("7")]).toBe("Ctrl+Alt+1");
  });

  it("resets everything after confirmation", async () => {
    mockAppInfo();
    useShortcutsStore.getState().assign("newCapture", "Ctrl+F1");
    useShortcutsStore.getState().assign(overlayActionId("a"), "Ctrl+F2");
    const { user } = renderApp("/shortcuts");

    await user.click(screen.getByRole("button", { name: "Reset to defaults" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Reset" }));

    expect(bindings()).toEqual(defaultBindings());
  });
});
