import { screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useOverlaysStore } from "@/stores/overlays";
import { makeOverlay, mockAppInfo, renderApp } from "@/test/render";

function seed() {
  useOverlaysStore.setState({
    overlays: [
      makeOverlay({ id: "a", name: "Tutorial video" }),
      makeOverlay({ id: "b", name: "Build output", sourceKind: "region", opacity: 80 }),
      makeOverlay({ id: "c", name: "Stock chart", sourceKind: "monitor", state: "sourceLost" }),
    ],
  });
}

const overlay = (id: string) =>
  useOverlaysStore.getState().overlays.find((candidate) => candidate.id === id);

describe("Overlay manager", () => {
  it("offers a new capture when there are no overlays", async () => {
    mockAppInfo();
    const { user } = renderApp("/overlays");

    expect(screen.getByText("No overlays yet")).toBeInTheDocument();
    await user.click(within(screen.getByRole("main")).getByRole("link", { name: "New capture" }));

    expect(screen.getByRole("heading", { level: 1, name: "New capture" })).toBeInTheDocument();
  });

  it("lists overlays as tabs and shows the first one's settings", () => {
    mockAppInfo();
    seed();
    renderApp("/overlays");

    const tabs = within(screen.getByRole("tablist", { name: "Overlays" })).getAllByRole("tab");
    expect(tabs.map((tab) => tab.textContent)).toEqual([
      expect.stringContaining("Tutorial video"),
      expect.stringContaining("Build output"),
      expect.stringContaining("Stock chart"),
    ]);
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");
    expect(within(screen.getByRole("tabpanel")).getByRole("textbox", { name: "Name" })).toHaveValue(
      "Tutorial video",
    );
  });

  it("switches overlays with the arrow keys", async () => {
    mockAppInfo();
    seed();
    const { user } = renderApp("/overlays");

    screen.getByRole("tab", { name: /Tutorial video/ }).focus();
    await user.keyboard("{ArrowDown}");

    expect(screen.getByRole("tab", { name: /Build output/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("slider", { name: "Opacity" })).toHaveAttribute("aria-valuenow", "80");
  });

  it("changes opacity, always-on-top, click-through and refresh rate", async () => {
    mockAppInfo();
    seed();
    const { user } = renderApp("/overlays");

    screen.getByRole("slider", { name: "Opacity" }).focus();
    await user.keyboard("{ArrowLeft}{ArrowLeft}");
    expect(overlay("a")?.opacity).toBe(90);
    await user.keyboard("{Home}");
    expect(overlay("a")?.opacity).toBe(10);

    await user.click(screen.getByRole("switch", { name: "Always on top" }));
    expect(overlay("a")?.alwaysOnTop).toBe(false);

    const clickThrough = screen.getByRole("switch", { name: "Click-through" });
    expect(clickThrough).toHaveAccessibleDescription(/emergency shortcut/);
    await user.click(clickThrough);
    expect(overlay("a")?.clickThrough).toBe(true);

    await user.click(screen.getByRole("combobox", { name: "Refresh rate" }));
    await user.click(await screen.findByRole("option", { name: "60 FPS" }));
    expect(overlay("a")?.refreshRate).toBe("fps60");

    // The other overlays are untouched.
    expect(overlay("b")).toMatchObject({ opacity: 80, clickThrough: false, refreshRate: "fps30" });
  });

  it("freezes and resumes, hides and shows", async () => {
    mockAppInfo();
    seed();
    const { user } = renderApp("/overlays");

    await user.click(screen.getByRole("button", { name: "Freeze" }));
    expect(overlay("a")?.state).toBe("frozen");
    await user.click(screen.getByRole("button", { name: "Resume" }));
    expect(overlay("a")?.state).toBe("live");

    await user.click(screen.getByRole("button", { name: "Hide" }));
    expect(overlay("a")?.state).toBe("hidden");
    expect(screen.getByRole("button", { name: "Freeze" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Show" }));
    expect(overlay("a")?.state).toBe("live");
  });

  it("renames on Enter and refuses an empty name", async () => {
    mockAppInfo();
    seed();
    const { user } = renderApp("/overlays");
    const name = screen.getByRole("textbox", { name: "Name" });

    await user.clear(name);
    expect(name).toBeInvalid();
    expect(screen.getByRole("alert")).toHaveTextContent("Enter a name.");
    await user.tab();
    expect(name).toHaveValue("Tutorial video");
    expect(overlay("a")?.name).toBe("Tutorial video");

    await user.clear(name);
    await user.type(name, "  Lecture  {Enter}");
    expect(overlay("a")?.name).toBe("Lecture");
    expect(screen.getByRole("tab", { name: /Lecture/ })).toBeInTheDocument();
  });

  it("duplicates an overlay and selects the copy", async () => {
    mockAppInfo();
    seed();
    const { user } = renderApp("/overlays");

    await user.click(screen.getByRole("button", { name: "Duplicate" }));

    expect(useOverlaysStore.getState().overlays.map((item) => item.name)).toEqual([
      "Tutorial video",
      "Tutorial video copy",
      "Build output",
      "Stock chart",
    ]);
    expect(screen.getByRole("tab", { name: /Tutorial video copy/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("textbox", { name: "Name" })).toHaveValue("Tutorial video copy");
    // The pressed button was replaced with the panel: focus moves to the copy's tab.
    expect(screen.getByRole("tab", { name: /Tutorial video copy/ })).toHaveFocus();
  });

  it("asks before removing, and keeps the overlay on Cancel", async () => {
    mockAppInfo();
    seed();
    const { user } = renderApp("/overlays");

    await user.click(screen.getByRole("button", { name: "Remove" }));
    const dialog = screen.getByRole("dialog", { name: 'Remove "Tutorial video"?' });
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(useOverlaysStore.getState().overlays).toHaveLength(3);

    await user.click(screen.getByRole("button", { name: "Remove" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Remove" }));

    expect(useOverlaysStore.getState().overlays.map((item) => item.id)).toEqual(["b", "c"]);
    expect(screen.getByRole("textbox", { name: "Name" })).toHaveValue("Build output");
    expect(await screen.findByText("Overlay removed")).toBeInTheDocument();
    // Focus is not lost with the removed overlay.
    await waitFor(() => expect(document.body).not.toHaveFocus());
  });

  it("explains a lost source and offers to pick another", async () => {
    mockAppInfo();
    seed();
    const { user } = renderApp("/overlays");

    await user.click(screen.getByRole("tab", { name: /Stock chart/ }));

    expect(screen.getByRole("alert")).toHaveTextContent("The source is no longer available");
    expect(screen.getByRole("button", { name: "Freeze" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Hide" })).toBeDisabled();
    await user.click(screen.getByRole("link", { name: "Choose a source" }));
    expect(screen.getByRole("heading", { level: 1, name: "New capture" })).toBeInTheDocument();
  });

  it("falls back to the first overlay when the selected one is closed elsewhere", async () => {
    mockAppInfo();
    seed();
    const { user } = renderApp("/overlays");
    await user.click(screen.getByRole("tab", { name: /Build output/ }));

    const { overlays, replaceAll } = useOverlaysStore.getState();
    replaceAll(overlays.filter((item) => item.id !== "b"));

    await waitFor(() =>
      expect(screen.getByRole("textbox", { name: "Name" })).toHaveValue("Tutorial video"),
    );
  });
});
