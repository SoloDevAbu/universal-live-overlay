import { screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useCaptureStore } from "@/stores/capture";
import { makeOverlayInfo, mockBackend, renderApp } from "@/test/render";

async function open(options: Parameters<typeof mockBackend>[0] = {}) {
  const backend = mockBackend({ overlays: [makeOverlayInfo("Tutorial video", 1)], ...options });
  const view = renderApp("/overlays");
  await screen.findByRole("tab", { name: /Tutorial video/ });
  return { backend, overlay: () => backend.overlays()[0], ...view };
}

const interactive = () => screen.findByRole("switch", { name: "Interactive" });
const MAC = { appInfo: { platform: "macos" } } as const;

describe("Interactive mode", () => {
  it("is off until the user turns it on, and then takes the place of click-through", async () => {
    const { user, overlay } = await open();
    expect(await interactive()).not.toBeChecked();
    expect(await interactive()).toHaveAccessibleDescription(/hold Alt and drag/);

    await user.click(screen.getByRole("switch", { name: "Click-through" }));
    await user.click(await interactive());
    await waitFor(() => expect(overlay()?.interactive).toBe(true));
    await waitFor(() =>
      expect(screen.getByRole("switch", { name: "Click-through" })).not.toBeChecked(),
    );

    await user.click(screen.getByRole("switch", { name: "Click-through" }));
    await waitFor(async () => expect(await interactive()).not.toBeChecked());
  });

  it("says why the source did not take a click, until one arrives", async () => {
    const { user, backend } = await open();
    await user.click(await interactive());
    await waitFor(async () => expect(await interactive()).toBeChecked());

    await backend.reportInput(1, "elevated");
    expect(await screen.findByText(/runs as administrator/)).toBeInTheDocument();
    await backend.reportInput(1, null);
    await waitFor(() => expect(screen.queryByText(/runs as administrator/)).toBeNull());
  });

  it("cannot be turned on without a source", async () => {
    const { user, backend } = await open();
    await user.click(await interactive());
    await backend.loseSource(1);
    await waitFor(async () => expect(await interactive()).toBeDisabled());
    expect(await interactive()).not.toBeChecked();
  });

  it("is left out where the system cannot do it", async () => {
    await open({ capture: { canForwardInput: false } });
    await screen.findByRole("switch", { name: "Show the mouse pointer" });
    expect(screen.queryByRole("switch", { name: "Interactive" })).toBeNull();
  });

  it("explains the permission on macOS before the system asks for it", async () => {
    const { user, backend, overlay } = await open({ ...MAC, inputPermission: "denied" });
    expect(await interactive()).toHaveAccessibleDescription(/hold Option and drag/);
    expect(await interactive()).toHaveAccessibleDescription(/only while they are in front/);
    await user.click(await interactive());

    await screen.findByRole("dialog", { name: "Allow the app to pass your clicks on" });
    expect(backend.callsOf("input_request_permission")).toEqual([]);
    await user.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByText(/Not allowed yet/)).toBeInTheDocument();
    expect(backend.callsOf("input_request_permission")).toHaveLength(1);

    // The user turns it on in System Settings and comes back.
    await user.click(screen.getByRole("button", { name: "Open System Settings" }));
    expect(backend.callsOf("permission_settings_open")).toEqual([{ permission: "accessibility" }]);
    backend.setInputPermission("granted");
    await user.click(screen.getByRole("button", { name: "Check again" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await waitFor(() => expect(overlay()?.interactive).toBe(true));
    expect(backend.callsOf("input_request_permission")).toHaveLength(1);
  });

  it("stays off when the user cancels while the permission is being checked", async () => {
    const { user, backend, overlay } = await open({ ...MAC, inputPermission: "denied" });
    await user.click(await interactive());
    await user.click(await screen.findByRole("button", { name: "Continue" }));
    await screen.findByText(/Not allowed yet/);

    backend.setInputPermission("granted");
    const answer = backend.hold("capture_status");
    const checks = backend.callsOf("capture_status").length;
    await user.click(screen.getByRole("button", { name: "Check again" }));
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    answer();
    await waitFor(() => expect(backend.callsOf("capture_status").length).toBeGreaterThan(checks));
    await waitFor(() => expect(useCaptureStore.getState().status?.inputPermission).toBe("granted"));
    expect(overlay()?.interactive).toBe(false);
    expect(backend.callsOf("overlay_update")).toEqual([]);
  });

  it("does nothing when the user would rather not allow it", async () => {
    const { user, backend, overlay } = await open({ ...MAC, inputPermission: "denied" });
    await user.click(await interactive());
    await user.click(await screen.findByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(overlay()?.interactive).toBe(false);
    expect(backend.callsOf("input_request_permission")).toEqual([]);
  });

  it("asks for nothing on macOS when the app is allowed already", async () => {
    const { user, backend, overlay } = await open(MAC);
    await user.click(await interactive());
    await waitFor(() => expect(overlay()?.interactive).toBe(true));
    expect(backend.callsOf("input_request_permission")).toEqual([]);
  });

  it("leads to the license screen in the free version", async () => {
    await open({ tier: "free" });
    expect(await screen.findByRole("link", { name: /Interactive/ })).toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "Interactive" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Reset Interactive" })).toBeNull();
  });

  it("can still be turned off after the license was removed", async () => {
    const overlays = [{ ...makeOverlayInfo("Tutorial video", 1), interactive: true }];
    const { user, overlay } = await open({ tier: "free", overlays });
    await user.click(await screen.findByRole("button", { name: "Reset Interactive" }));
    await waitFor(() => expect(overlay()?.interactive).toBe(false));
    expect(screen.queryByRole("button", { name: "Reset Interactive" })).toBeNull();
  });
});
