import { screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { FakeBackend, FakeBackendOptions } from "@/dev/fakeBackend";
import {
  makeOverlayInfo,
  makeSavedLayout,
  mockAppInfo,
  mockBackend,
  renderApp,
} from "@/test/render";

/** A display the stand-in has, so the overlay is found again. */
const chart = () => makeOverlayInfo("Stock chart", 1, { kind: "monitor", id: 2 });
/** A window the stand-in does not have. */
const video = () => makeOverlayInfo("Tutorial video", 2);

const names = (backend: FakeBackend) => backend.layouts().map(({ info }) => info.name);

const twoLayouts = () => [
  makeSavedLayout({ id: 1, name: "Coding" }, [chart(), video()]),
  makeSavedLayout({ id: 2, name: "Trading" }, [chart()]),
];

/** The app on the layouts screen, once the layouts are listed. */
async function open(options: FakeBackendOptions = {}) {
  const backend = mockBackend({ layouts: twoLayouts(), ...options });
  const view = renderApp("/layouts");
  await screen.findByRole("list", { name: "Saved layouts" });
  return { backend, ...view };
}

const rows = () =>
  within(screen.getByRole("list", { name: "Saved layouts" }))
    .getAllByRole("listitem")
    .map((row) => row.textContent);

describe("Saved layouts", () => {
  it("cannot save while there is no overlay, and says why", () => {
    mockAppInfo();
    renderApp("/layouts");

    expect(screen.getByRole("button", { name: "Save current layout" })).toBeDisabled();
    expect(screen.getByText(/Create an overlay first/)).toBeInTheDocument();
  });

  it("saves the current overlays under a name", async () => {
    const backend = mockBackend({ overlays: [chart(), video()] });
    const { user } = renderApp("/layouts");

    const save = screen.getByRole("button", { name: "Save current layout" });
    await waitFor(() => expect(save).toBeEnabled());
    await user.click(save);
    const dialog = screen.getByRole("dialog", { name: "Save current layout" });
    expect(dialog).toHaveAccessibleDescription("Saves the 2 overlays open now.");
    const field = within(dialog).getByRole("textbox", { name: "Name" });
    expect(field).toHaveFocus();
    await user.type(field, "  Coding  {Enter}");

    expect(await screen.findByText('Saved "Coding"')).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(backend.callsOf("layout_save")).toEqual([{ name: "Coding", overlays: [1, 2] }]);
    expect(rows()).toEqual([expect.stringMatching(/^Coding2 overlays · Saved .+/)]);
  });

  it("leaves the capture preview out", async () => {
    const backend = mockBackend({ overlays: [chart(), { ...video(), preview: true }] });
    const { user } = renderApp("/layouts");

    const save = screen.getByRole("button", { name: "Save current layout" });
    await waitFor(() => expect(save).toBeEnabled());
    await user.click(save);
    await user.type(screen.getByRole("textbox", { name: "Name" }), "Chart{Enter}");

    await screen.findByText('Saved "Chart"');
    expect(backend.callsOf("layout_save")).toEqual([{ name: "Chart", overlays: [1] }]);
  });

  it("asks for a name instead of saving an empty or a taken one", async () => {
    const { user, backend } = await open({ overlays: [chart()] });
    await user.click(screen.getByRole("button", { name: "Save current layout" }));
    const field = screen.getByRole("textbox", { name: "Name" });

    await user.type(field, "   ");
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("alert")).toHaveTextContent("Enter a name.");
    expect(field).toBeInvalid();
    expect(backend.callsOf("layout_save")).toEqual([]);

    await user.clear(field);
    await user.type(field, "coding{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Another layout already has this name.",
    );
    // The dialog stays open with what was typed.
    expect(field).toHaveValue("coding");

    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(names(backend)).toEqual(["Coding", "Trading"]);
  });

  it("renames a layout, starting from its current name", async () => {
    const { user, backend } = await open();

    await user.click(screen.getByRole("button", { name: "Rename Trading" }));
    const field = screen.getByRole("textbox", { name: "Name" });
    expect(field).toHaveValue("Trading");
    await user.clear(field);
    await user.type(field, "Markets");
    await user.click(screen.getByRole("button", { name: "Rename" }));

    expect(await screen.findByRole("button", { name: "Rename Markets" })).toBeInTheDocument();
    expect(names(backend)).toEqual(["Coding", "Markets"]);
  });

  it("deletes only after confirmation", async () => {
    const { user, backend } = await open();

    await user.click(screen.getByRole("button", { name: "Delete Coding" }));
    const dialog = screen.getByRole("dialog", { name: 'Delete "Coding"?' });
    await user.keyboard("{Escape}");
    expect(dialog).not.toBeInTheDocument();
    expect(names(backend)).toEqual(["Coding", "Trading"]);

    await user.click(screen.getByRole("button", { name: "Delete Coding" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete" }));

    expect(await screen.findByText("Layout deleted")).toBeInTheDocument();
    expect(names(backend)).toEqual(["Trading"]);
  });

  it("restores a layout at once when nothing is open, and says what is missing", async () => {
    const { user, backend } = await open();

    await user.click(screen.getByRole("button", { name: "Restore Coding" }));

    expect(await screen.findByText('Restored "Coding"')).toBeInTheDocument();
    expect(screen.getByText(/1 overlay waits for its window or display/)).toBeInTheDocument();
    expect(backend.callsOf("layout_restore")).toEqual([{ id: 1, keepOpen: false }]);
    expect(backend.overlays().map((overlay) => overlay.state)).toEqual(["live", "sourceLost"]);
  });

  it("asks what becomes of the overlays that are open", async () => {
    const { user, backend } = await open({ overlays: [video()] });
    const restore = async () => {
      await user.click(screen.getByRole("button", { name: "Restore Trading" }));
      return screen.findByRole("dialog", { name: 'Restore "Trading"?' });
    };
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Save current layout" })).toBeEnabled(),
    );

    const dialog = await restore();
    expect(dialog).toHaveAccessibleDescription(/^1 overlay is open now/);
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(backend.callsOf("layout_restore")).toEqual([]);

    await user.click(within(await restore()).getByRole("button", { name: "Keep both" }));
    await waitFor(() => expect(backend.overlays()).toHaveLength(2));

    await user.click(within(await restore()).getByRole("button", { name: "Replace" }));
    await waitFor(() => expect(backend.overlays()).toHaveLength(1));
    expect(backend.callsOf("layout_restore")).toEqual([
      { id: 2, keepOpen: true },
      { id: 2, keepOpen: false },
    ]);
  });

  it("does not offer to restore a layout with nothing in it", async () => {
    await open({ layouts: [makeSavedLayout({ id: 1, name: "Empty" }, [])] });
    expect(screen.getByRole("button", { name: "Restore Empty" })).toBeDisabled();
  });

  it("moves layouts up and down from the menu", async () => {
    const { user, backend } = await open();
    const menu = screen.getByRole("button", { name: "More actions for Trading" });

    await user.click(menu);
    expect(screen.getByRole("menuitem", { name: "Move down" })).toHaveAttribute("aria-disabled");
    await user.click(screen.getByRole("menuitem", { name: "Move up" }));

    await waitFor(() => expect(names(backend)).toEqual(["Trading", "Coding"]));
    await waitFor(() =>
      expect(rows()).toEqual([
        expect.stringContaining("Trading"),
        expect.stringContaining("Coding"),
      ]),
    );
  });

  it("replaces what a layout holds with the overlays that are open", async () => {
    const { user, backend } = await open({ overlays: [chart(), video()] });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Save current layout" })).toBeEnabled(),
    );
    const menu = screen.getByRole("button", { name: "More actions for Trading" });
    await user.click(menu);
    await user.click(screen.getByRole("menuitem", { name: "Replace with open overlays" }));

    const dialog = await screen.findByRole("dialog", {
      name: 'Replace what is saved in "Trading"?',
    });
    expect(backend.callsOf("layout_update")).toEqual([]);
    await user.click(within(dialog).getByRole("button", { name: "Replace" }));

    expect(await screen.findByText('Updated "Trading"')).toBeInTheDocument();
    expect(backend.callsOf("layout_update")).toEqual([{ id: 2, overlays: [1, 2] }]);
    // Focus is back where the action started.
    expect(menu).toHaveFocus();
  });

  it("shows what a layout holds and takes an overlay out of it", async () => {
    const { user, backend } = await open();
    await user.click(screen.getByRole("button", { name: "More actions for Coding" }));
    await user.click(screen.getByRole("menuitem", { name: "Show its overlays" }));

    const dialog = await screen.findByRole("dialog", { name: 'Overlays in "Coding"' });
    const items = await within(dialog).findAllByRole("listitem");
    expect(items.map((item) => item.textContent)).toEqual([
      expect.stringContaining("Stock chartDisplay 2"),
      expect.stringContaining("Tutorial videoBrowser"),
    ]);

    await user.click(
      within(dialog).getByRole("button", { name: "Take Tutorial video out of the layout" }),
    );
    await waitFor(() => expect(within(dialog).getAllByRole("listitem")).toHaveLength(1));
    expect(within(dialog).getByRole("button", { name: "Done" })).toHaveFocus();
    expect(backend.layouts()[0]?.items).toHaveLength(1);

    await user.click(
      within(dialog).getByRole("button", { name: "Take Stock chart out of the layout" }),
    );
    expect(await within(dialog).findByText(/no overlays any more/)).toBeInTheDocument();
  });

  it("says so when a layout's overlays cannot be read", async () => {
    const { user, backend } = await open();
    backend.failNext("layout_details", { code: "layoutNotFound", message: "Gone." });
    await user.click(screen.getByRole("button", { name: "More actions for Coding" }));
    await user.click(screen.getByRole("menuitem", { name: "Show its overlays" }));

    expect(await screen.findByText("That layout no longer exists.")).toBeInTheDocument();
  });

  it("does not call layouts that cannot be read empty, and reads them on request", async () => {
    const backend = mockBackend({ layouts: twoLayouts() });
    backend.failNext("layouts_list", { code: "storage", message: "Unreadable." });
    const { user } = renderApp("/layouts");

    expect(await screen.findByText("Your saved layouts could not be read")).toBeInTheDocument();
    expect(screen.queryByText("No saved layouts")).toBeNull();
    await user.click(screen.getByRole("button", { name: "Try again" }));

    expect(await screen.findByRole("list", { name: "Saved layouts" })).toBeInTheDocument();
  });
});
