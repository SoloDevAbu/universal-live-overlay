import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useOverlaysStore } from "@/stores/overlays";
import { useSettingsStore } from "@/stores/settings";
import { type CaptureSource, useSourcesStore } from "@/stores/sources";
import { APP_INFO, mockAppInfo, renderApp } from "@/test/render";

const SOURCES: CaptureSource[] = [
  { id: "w1", kind: "window", label: "Project notes", detail: "Text editor" },
  { id: "w2", kind: "window", label: "Terminal", detail: "Terminal" },
  { id: "m1", kind: "monitor", label: "Display 1", detail: "2560 × 1440" },
];

describe("Capture selector", () => {
  it("says so when the system cannot capture", async () => {
    mockAppInfo({ ...APP_INFO, platform: "other", captureSupported: false });
    renderApp("/capture");

    expect(
      await screen.findByText("Screen capture is not available on this system"),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Create overlay" })).not.toBeInTheDocument();
  });

  it("has an empty state for each kind of source", async () => {
    mockAppInfo();
    const { user } = renderApp("/capture");

    expect(screen.getByText("No windows to show")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Create overlay" })).toBeDisabled();

    await user.click(screen.getByRole("radio", { name: "Monitor" }));
    expect(screen.getByText("No monitors to show")).toBeInTheDocument();
    expect(screen.getByText("Connected displays are listed here.")).toBeInTheDocument();
  });

  it("falls back to window capture for an unknown mode in the address", () => {
    mockAppInfo();
    renderApp("/capture?source=nonsense");
    expect(screen.getByRole("radio", { name: "Window" })).toBeChecked();
  });

  it("lists windows or monitors depending on the mode", async () => {
    mockAppInfo();
    useSourcesStore.setState({ sources: SOURCES });
    const { user } = renderApp("/capture");

    const windows = screen.getByRole("radiogroup", { name: "Open windows" });
    expect(within(windows).getAllByRole("radio")).toHaveLength(2);

    await user.click(screen.getByRole("radio", { name: "Screen region" }));
    const monitors = screen.getByRole("radiogroup", { name: "Monitor to select on" });
    expect(within(monitors).getAllByRole("radio")).toHaveLength(1);
    expect(within(monitors).getByRole("radio", { name: /Display 1/ })).toBeInTheDocument();
  });

  it("creates an overlay from the chosen window with the default refresh rate", async () => {
    mockAppInfo();
    useSourcesStore.setState({ sources: SOURCES });
    useSettingsStore.getState().update({ defaultRefreshRate: "fps60" });
    const { user } = renderApp("/capture");

    await user.click(screen.getByRole("radio", { name: /Terminal/ }));
    expect(screen.getByTestId("capture-preview")).toHaveTextContent("A live preview of Terminal");
    await user.click(screen.getByRole("button", { name: "Create overlay" }));

    expect(useOverlaysStore.getState().overlays).toEqual([
      expect.objectContaining({
        name: "Terminal",
        sourceKind: "window",
        sourceLabel: "Terminal",
        state: "live",
        refreshRate: "fps60",
        clickThrough: false,
      }),
    ]);
    expect(screen.getByRole("heading", { level: 1, name: "Overlays" })).toBeInTheDocument();
    expect(await screen.findByText("Overlay created")).toBeInTheDocument();
  });

  it("chooses a source with the arrow keys, as one tab stop", async () => {
    mockAppInfo();
    useSourcesStore.setState({ sources: SOURCES });
    const { user } = renderApp("/capture");
    const first = screen.getByRole("radio", { name: /Project notes/ });
    const second = screen.getByRole("radio", { name: /Terminal/ });
    expect(first).toHaveAttribute("tabindex", "0");
    expect(second).toHaveAttribute("tabindex", "-1");

    first.focus();
    await user.keyboard("{ArrowDown}");
    expect(second).toBeChecked();
    expect(second).toHaveFocus();
    expect(second).toHaveAttribute("tabindex", "0");
    expect(first).toHaveAttribute("tabindex", "-1");

    await user.keyboard("{ArrowDown}");
    expect(first).toBeChecked();
    await user.keyboard("{ArrowUp}");
    expect(second).toBeChecked();
  });

  it("forgets the chosen source when the mode changes", async () => {
    mockAppInfo();
    useSourcesStore.setState({ sources: SOURCES });
    const { user } = renderApp("/capture");
    await user.click(screen.getByRole("radio", { name: /Terminal/ }));
    expect(screen.getByRole("button", { name: "Create overlay" })).toBeEnabled();

    await user.click(screen.getByRole("radio", { name: "Monitor" }));

    expect(screen.getByRole("button", { name: "Create overlay" })).toBeDisabled();
  });

  it("keeps crop numbers off until asked for, and applies them to the overlay", async () => {
    mockAppInfo();
    useSourcesStore.setState({ sources: SOURCES });
    const { user } = renderApp("/capture");
    const width = screen.getByRole("spinbutton", { name: "Width" });
    expect(width).toBeDisabled();

    await user.click(screen.getByRole("radio", { name: /Terminal/ }));
    expect(width).toBeDisabled();
    await user.click(screen.getByRole("checkbox", { name: "Capture only part of it" }));
    expect(width).toBeEnabled();

    await user.clear(width);
    await user.type(width, "640");
    const height = screen.getByRole("spinbutton", { name: "Height" });
    await user.clear(height);
    await user.type(height, "4");
    await user.tab();
    // Too small to be useful: raised to the minimum when the field is left.
    expect(height).toHaveValue(16);

    await user.click(screen.getByRole("button", { name: "Create overlay" }));
    expect(useOverlaysStore.getState().overlays[0]?.sourceLabel).toBe("Terminal, 640 × 16");
  });

  it("always asks for a region in region mode", async () => {
    mockAppInfo();
    useSourcesStore.setState({ sources: SOURCES });
    const { user } = renderApp("/capture?source=region");

    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
    await user.click(screen.getByRole("radio", { name: /Display 1/ }));
    expect(screen.getByRole("spinbutton", { name: "Left" })).toBeEnabled();
    expect(screen.getByRole("group", { name: /Region/ })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Create overlay" }));
    expect(useOverlaysStore.getState().overlays[0]).toMatchObject({
      sourceKind: "region",
      sourceLabel: "Display 1, 1280 × 720",
    });
  });
});
