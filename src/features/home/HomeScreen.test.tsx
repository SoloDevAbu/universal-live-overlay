import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useLayoutsStore } from "@/stores/layouts";
import { useOverlaysStore } from "@/stores/overlays";
import { makeLayout, makeOverlayInfo, mockAppInfo, renderApp } from "@/test/render";

describe("Home", () => {
  it("explains what to do when there is nothing yet", () => {
    mockAppInfo();
    renderApp("/");

    expect(screen.getByText("No overlays yet")).toBeInTheDocument();
    expect(screen.getByText("No saved layouts")).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Manage" })).not.toBeInTheDocument();
  });

  it.each([
    ["Window", "window"],
    ["Screen region", "region"],
    ["Monitor", "monitor"],
  ])("starts a %s capture with that mode chosen", async (title, mode) => {
    mockAppInfo();
    const { user } = renderApp("/");
    const section = screen.getByRole("region", { name: "Start a capture" });

    await user.click(within(section).getByRole("link", { name: new RegExp(`^${title}`) }));

    expect(screen.getByRole("heading", { level: 1, name: "New capture" })).toBeInTheDocument();
    const checked = screen
      .getAllByRole("radio", { checked: true })
      .map((radio) => radio.textContent);
    expect(checked).toEqual([title]);
    expect(mode).toBeTruthy();
  });

  it("lists active overlays with their state and links to the manager", async () => {
    mockAppInfo();
    useOverlaysStore.setState({
      overlays: [
        makeOverlayInfo("Tutorial video", 1),
        {
          ...makeOverlayInfo("Stock chart", 2, { kind: "monitor", id: 2 }),
          state: "sourceLost",
          lostReason: "sourceClosed",
        },
      ],
    });
    const { user } = renderApp("/");

    const rows = within(screen.getByRole("list", { name: "Active overlays" })).getAllByRole(
      "listitem",
    );
    expect(rows[0]).toHaveTextContent("Tutorial video");
    expect(rows[0]).toHaveTextContent("Live");
    expect(rows[1]).toHaveTextContent("Stock chart");
    expect(rows[1]).toHaveTextContent("Source lost");

    await user.click(screen.getByRole("link", { name: "Manage" }));
    expect(screen.getByRole("heading", { level: 1, name: "Overlays" })).toBeInTheDocument();
  });

  it("shows five overlays and says how many more there are", () => {
    mockAppInfo();
    useOverlaysStore.setState({
      overlays: Array.from({ length: 7 }, (_, index) =>
        makeOverlayInfo(`Overlay ${index}`, index + 1),
      ),
    });
    renderApp("/");

    expect(
      within(screen.getByRole("list", { name: "Active overlays" })).getAllByRole("listitem"),
    ).toHaveLength(5);
    expect(screen.getByText("And 2 more.")).toBeInTheDocument();
  });

  it("shows the three most recent layouts and restores one", async () => {
    mockAppInfo();
    useLayoutsStore.setState({
      layouts: ["Coding", "Trading", "Design", "Old"].map((name, index) =>
        makeLayout({ id: `l${index}`, name, overlayCount: index + 1 }),
      ),
    });
    const { user } = renderApp("/");

    const list = screen.getByRole("list", { name: "Recent layouts" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows.map((row) => row.textContent)).toEqual([
      expect.stringContaining("Coding"),
      expect.stringContaining("Trading"),
      expect.stringContaining("Design"),
    ]);
    expect(rows[0]).toHaveTextContent("1 overlay ·");
    expect(rows[1]).toHaveTextContent("2 overlays ·");

    await user.click(within(list).getByRole("button", { name: "Restore Trading" }));
    expect(await screen.findByText('Restored "Trading"')).toBeInTheDocument();
  });
});
