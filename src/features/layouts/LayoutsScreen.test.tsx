import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useLayoutsStore } from "@/stores/layouts";
import { useOverlaysStore } from "@/stores/overlays";
import { makeLayout, makeOverlayInfo, mockAppInfo, renderApp } from "@/test/render";

const names = () => useLayoutsStore.getState().layouts.map((layout) => layout.name);

describe("Saved layouts", () => {
  it("cannot save while there is no overlay, and says why", () => {
    mockAppInfo();
    renderApp("/layouts");

    expect(screen.getByRole("button", { name: "Save current layout" })).toBeDisabled();
    expect(screen.getByText(/Create an overlay first/)).toBeInTheDocument();
  });

  it("saves the current overlays under a name", async () => {
    mockAppInfo();
    useOverlaysStore.setState({ overlays: [makeOverlayInfo("One", 1), makeOverlayInfo("Two", 2)] });
    const { user } = renderApp("/layouts");

    await user.click(screen.getByRole("button", { name: "Save current layout" }));
    const dialog = screen.getByRole("dialog", { name: "Save current layout" });
    expect(dialog).toHaveAccessibleDescription("Saves the 2 overlays open now.");
    const field = within(dialog).getByRole("textbox", { name: "Name" });
    expect(field).toHaveFocus();
    await user.type(field, "  Coding  {Enter}");

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(useLayoutsStore.getState().layouts).toEqual([
      expect.objectContaining({ name: "Coding", overlayCount: 2 }),
    ]);
    const row = within(screen.getByRole("list", { name: "Saved layouts" })).getByRole("listitem");
    expect(row).toHaveTextContent("Coding");
    expect(row).toHaveTextContent("2 overlays");
    expect(await screen.findByText('Saved "Coding"')).toBeInTheDocument();
  });

  it("asks for a name instead of saving an empty one", async () => {
    mockAppInfo();
    useOverlaysStore.setState({ overlays: [makeOverlayInfo()] });
    const { user } = renderApp("/layouts");
    await user.click(screen.getByRole("button", { name: "Save current layout" }));

    await user.type(screen.getByRole("textbox", { name: "Name" }), "   ");
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(screen.getByRole("alert")).toHaveTextContent("Enter a name.");
    expect(screen.getByRole("textbox", { name: "Name" })).toBeInvalid();
    expect(names()).toEqual([]);

    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(names()).toEqual([]);
  });

  it("renames a layout, starting from its current name", async () => {
    mockAppInfo();
    useLayoutsStore.setState({
      layouts: [makeLayout({ id: "x", name: "Coding" }), makeLayout({ id: "y", name: "Trading" })],
    });
    const { user } = renderApp("/layouts");

    await user.click(screen.getByRole("button", { name: "Rename Trading" }));
    const field = screen.getByRole("textbox", { name: "Name" });
    expect(field).toHaveValue("Trading");
    await user.clear(field);
    await user.type(field, "Markets");
    await user.click(screen.getByRole("button", { name: "Rename" }));

    expect(names()).toEqual(["Coding", "Markets"]);
    expect(screen.getByRole("button", { name: "Rename Markets" })).toBeInTheDocument();
  });

  it("deletes only after confirmation", async () => {
    mockAppInfo();
    useLayoutsStore.setState({
      layouts: [makeLayout({ id: "x", name: "Coding" }), makeLayout({ id: "y", name: "Trading" })],
    });
    const { user } = renderApp("/layouts");

    await user.click(screen.getByRole("button", { name: "Delete Coding" }));
    const dialog = screen.getByRole("dialog", { name: 'Delete "Coding"?' });
    await user.keyboard("{Escape}");
    expect(dialog).not.toBeInTheDocument();
    expect(names()).toEqual(["Coding", "Trading"]);

    await user.click(screen.getByRole("button", { name: "Delete Coding" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete" }));

    expect(names()).toEqual(["Trading"]);
    expect(await screen.findByText("Layout deleted")).toBeInTheDocument();
  });

  it("restores a layout", async () => {
    mockAppInfo();
    useLayoutsStore.setState({ layouts: [makeLayout({ name: "Coding" })] });
    const { user } = renderApp("/layouts");

    await user.click(screen.getByRole("button", { name: "Restore Coding" }));

    expect(await screen.findByText('Restored "Coding"')).toBeInTheDocument();
  });
});
