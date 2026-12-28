import { fireEvent, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { setPrivacyMode } from "@/ipc/commands";
import { makeOverlayInfo, mockBackend, renderApp } from "@/test/render";

async function open(options: Parameters<typeof mockBackend>[0] = {}) {
  const backend = mockBackend({ overlays: [makeOverlayInfo()], ...options });
  const view = renderApp("/overlays");
  await screen.findByRole("tab");
  return { backend, config: () => backend.overlays()[0]?.config, ...view };
}

describe("How an overlay looks", () => {
  it("changes corners, border, shadow and proportions, one without undoing another", async () => {
    const { user, config } = await open();
    expect(screen.queryByLabelText("Border color")).toBeNull();

    screen.getByRole("slider", { name: "Rounded corners" }).focus();
    await user.keyboard("{ArrowRight}{ArrowRight}");
    await waitFor(() => expect(config()?.style.cornerRadius).toBe(2));
    screen.getByRole("slider", { name: "Border" }).focus();
    await user.keyboard("{ArrowRight}");
    await waitFor(() => expect(config()?.style.borderWidth).toBe(1));
    await user.click(screen.getByRole("switch", { name: "Shadow" }));
    await waitFor(() => expect(config()?.style.shadow).toBe(true));
    await user.click(screen.getByRole("switch", { name: "Keep proportions" }));
    await waitFor(() => expect(config()?.aspectLocked).toBe(true));

    expect(config()?.style).toMatchObject({ cornerRadius: 2, borderWidth: 1, shadow: true });
  });

  it("keeps a change that the engine has not answered yet when another one follows", async () => {
    const { user, backend, config } = await open();
    const release = backend.hold("overlay_update");
    screen.getByRole("slider", { name: "Rounded corners" }).focus();
    await user.keyboard("{ArrowRight}");
    await user.click(screen.getByRole("switch", { name: "Shadow" }));
    await user.click(screen.getByRole("switch", { name: "Shadow" }));
    screen.getByRole("slider", { name: "Magnify" }).focus();
    await user.keyboard("{ArrowRight}");
    release();

    await waitFor(() => expect(config()?.view.zoomPercent).toBe(125));
    expect(config()?.style).toMatchObject({ cornerRadius: 1, shadow: true });
    expect(backend.callsOf("overlay_update")).toHaveLength(2);
  });

  it("sends a picked colour and keeps its transparency", async () => {
    const overlay = makeOverlayInfo();
    overlay.config.style = {
      ...overlay.config.style,
      background: { r: 0, g: 0, b: 0, a: 128 },
    };
    const { config } = await open({ overlays: [overlay] });

    const field = screen.getByLabelText("Background");
    expect(field).toHaveValue("#000000");
    fireEvent.change(field, { target: { value: "#ff8000" } });

    await waitFor(() =>
      expect(config()?.style.background).toEqual({ r: 255, g: 128, b: 0, a: 128 }),
    );
    await waitFor(() => expect(field).toHaveValue("#ff8000"));
  });

  it("offers a background only where the picture can leave space", async () => {
    const { user, config } = await open();
    await user.click(screen.getByRole("combobox", { name: "Fit" }));
    await user.click(await screen.findByRole("option", { name: "Fill, cut the edges" }));
    await waitFor(() => expect(config()?.view.fit).toBe("cover"));
    await waitFor(() => expect(screen.queryByLabelText("Background")).toBeNull());
  });

  it("magnifies, and moves the picture only while it is magnified", async () => {
    const { user, config } = await open();
    expect(screen.queryByRole("slider", { name: "Left to right" })).toBeNull();

    screen.getByRole("slider", { name: "Magnify" }).focus();
    await user.keyboard("{ArrowRight}");
    await waitFor(() => expect(config()?.view.zoomPercent).toBe(125));

    (await screen.findByRole("slider", { name: "Left to right" })).focus();
    await user.keyboard("{Home}");
    screen.getByRole("slider", { name: "Top to bottom" }).focus();
    await user.keyboard("{End}");
    await waitFor(() =>
      expect(config()?.view).toEqual({ fit: "contain", zoomPercent: 125, panX: -1000, panY: 1000 }),
    );
  });

  it("shows the engine's value again when a change is refused", async () => {
    const { user, backend } = await open();
    backend.failNext("overlay_update", { code: "internal", message: "No." });
    const slider = screen.getByRole("slider", { name: "Rounded corners" });
    slider.focus();
    await user.keyboard("{ArrowRight}");
    expect(await screen.findByText("The overlay could not be changed")).toBeInTheDocument();
    await waitFor(() => expect(slider).toHaveAttribute("aria-valuenow", "0"));
  });

  it("switches snapping and the controls for one overlay", async () => {
    const { user, config } = await open();
    await user.click(screen.getByRole("switch", { name: "Snap" }));
    await waitFor(() => expect(config()?.snap).toBe(false));
    await user.click(screen.getByRole("switch", { name: "Show controls on the overlay" }));
    await waitFor(() => expect(config()?.showControls).toBe(false));
  });
});

describe("Privacy mode", () => {
  it("hides sensitive overlays, says why, and brings them back", async () => {
    const { user, backend } = await open();
    await user.click(screen.getByRole("switch", { name: "Sensitive" }));
    await waitFor(() => expect(backend.overlays()[0]?.config.sensitive).toBe(true));

    const mode = screen.getByRole("switch", { name: "Privacy mode" });
    await waitFor(() => expect(mode).toBeEnabled());
    await user.click(mode);

    expect(await screen.findByText(/Hidden by privacy mode/)).toBeInTheDocument();
    expect(mode).toBeChecked();
    await user.click(mode);
    await waitFor(() => expect(screen.queryByText(/Hidden by privacy mode/)).toBeNull());
  });

  it("goes back and says so when it cannot be switched", async () => {
    const { user, backend } = await open();
    const mode = screen.getByRole("switch", { name: "Privacy mode" });
    await waitFor(() => expect(mode).toBeEnabled());
    backend.failNext("privacy_mode_set", { code: "internal", message: "No." });
    await user.click(mode);
    expect(await screen.findByText("Privacy mode did not work as it should")).toBeInTheDocument();
    await waitFor(() => expect(mode).not.toBeChecked());
  });

  it("stays on when it is on but an overlay could not be hidden", async () => {
    const { user, backend } = await open();
    const mode = screen.getByRole("switch", { name: "Privacy mode" });
    await waitFor(() => expect(mode).toBeEnabled());
    await setPrivacyMode(true);
    const asked = backend.callsOf("privacy_mode_get").length;
    backend.failNext("privacy_mode_set", { code: "internal", message: "Still on the screen." });
    await user.click(mode);
    expect(await screen.findByText("Still on the screen.")).toBeInTheDocument();
    await waitFor(() => expect(backend.callsOf("privacy_mode_get")).toHaveLength(asked + 1));
    await waitFor(() => expect(mode).toBeChecked());
  });
});
