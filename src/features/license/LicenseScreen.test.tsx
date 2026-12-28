import { screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { licenseStatus, SAMPLE_LICENSE_KEY } from "@/dev/fakeBackend";
import { useLicenseStore } from "@/stores/license";
import { mockBackend, renderApp } from "@/test/render";

const keyField = () => screen.findByRole("textbox", { name: "License key" });

describe("License screen", () => {
  it("says what the free version has and what Pro adds, and on how many devices a key works", async () => {
    mockBackend({ tier: "free" });
    renderApp("/license");

    expect(await screen.findByText(/You are using the free version/)).toBeInTheDocument();
    const adds = within(screen.getByRole("region", { name: "What Pro adds" }));
    expect(adds.getByText("Saved layouts")).toBeInTheDocument();
    expect(adds.getByText("Live magnification")).toBeInTheDocument();
    const free = within(screen.getByRole("region", { name: "In the free version" }));
    expect(free.getByText("One overlay at a time")).toBeInTheDocument();
    expect(free.getByText(/emergency recovery/)).toBeInTheDocument();
    expect(await keyField()).toHaveAccessibleDescription(/never sent anywhere.*up to 2 devices/);
  });

  it("follows the native table when a feature moves to the free version", async () => {
    const free = licenseStatus("free");
    mockBackend({
      tier: "free",
      license: { capabilities: { maxOverlays: 3, features: ["snapping"] } },
    });
    expect(free.capabilities.features).toEqual([]);
    renderApp("/license");

    const list = within(await screen.findByRole("region", { name: "In the free version" }));
    expect(list.getByText("Up to 3 overlays at a time")).toBeInTheDocument();
    expect(list.getByText(/Snapping/)).toBeInTheDocument();
    const adds = within(screen.getByRole("region", { name: "What Pro adds" }));
    expect(adds.queryByText(/Snapping/)).toBeNull();
  });

  it("unlocks Pro with a pasted key", async () => {
    const backend = mockBackend({ tier: "free" });
    const { user } = renderApp("/license");
    const submit = await screen.findByRole("button", { name: "Unlock Pro" });
    expect(submit).toBeDisabled();

    await user.click(await keyField());
    await user.paste(SAMPLE_LICENSE_KEY);
    await user.click(submit);

    expect(await screen.findByText(/You have Pro/)).toBeInTheDocument();
    expect(backend.callsOf("license_activate")).toEqual([{ key: SAMPLE_LICENSE_KEY }]);
    expect(screen.getByText("0123-4567-89AB-CDEF")).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "License key" })).toBeNull();
    expect(screen.getByRole("link", { name: /License Pro/ })).toBeInTheDocument();
  });

  it("says why a key is not accepted and keeps it for correcting", async () => {
    mockBackend({ tier: "free" });
    const { user } = renderApp("/license");

    const field = await keyField();
    await user.type(field, "ULO1-WRONG{Enter}");

    expect(await screen.findByRole("alert")).toHaveTextContent(/This license key is not valid/);
    expect(field).toHaveValue("ULO1-WRONG");
    expect(field).toBeInvalid();
    expect(useLicenseStore.getState().status?.tier).toBe("free");

    await user.type(field, "X");
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("takes the key off the device after asking", async () => {
    const backend = mockBackend();
    const { user } = renderApp("/license");

    await user.click(await screen.findByRole("button", { name: "Remove from this device" }));
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveTextContent(/overlays, layouts, settings and shortcuts stay/);
    expect(backend.callsOf("license_remove")).toEqual([]);
    await user.click(within(dialog).getByRole("button", { name: "Remove" }));

    expect(await screen.findByText(/You are using the free version/)).toBeInTheDocument();
  });

  it("keeps Pro and says so when the key cannot be removed", async () => {
    const backend = mockBackend();
    backend.failNext("license_remove", { code: "storage", message: "disk full" });
    const { user } = renderApp("/license");
    await user.click(await screen.findByRole("button", { name: "Remove from this device" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Remove" }));

    expect(await screen.findByText("The license key could not be removed")).toBeInTheDocument();
    expect(screen.getByText(/You have Pro/)).toBeInTheDocument();
  });

  it("tells the user when the saved key is no longer accepted", async () => {
    mockBackend({ tier: "free", license: { storedKeyRejected: true } });
    renderApp("/license");
    expect(await screen.findByRole("alert")).toHaveTextContent(/not accepted by this version/);
  });

  it("asks for the key and mentions no free version when there is none", async () => {
    mockBackend({
      tier: "free",
      license: { capabilities: { maxOverlays: 0, features: [] } },
    });
    const { user } = renderApp("/license");

    expect(await screen.findByText(/Enter your license key to start/)).toBeInTheDocument();
    expect(screen.queryByText(/free version/i)).toBeNull();
    expect(screen.queryByRole("region", { name: "In the free version" })).toBeNull();

    await user.click(screen.getByRole("link", { name: "New capture" }));
    expect(screen.getByText("Enter your license key to create overlays.")).toBeInTheDocument();
  });

  it("locks nothing while the answer is still on its way", async () => {
    const backend = mockBackend({ tier: "free" });
    const release = backend.hold("license_status");
    renderApp("/shortcuts");

    expect(
      await screen.findByRole("button", { name: /Change shortcut for New capture/i }),
    ).toBeInTheDocument();
    release();
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: /Change shortcut for New capture/i })).toBeNull(),
    );
  });

  it("keeps a new key over an older answer to the first question", async () => {
    const backend = mockBackend({ tier: "free" });
    const release = backend.hold("license_status");
    const first = useLicenseStore.getState().load();
    await useLicenseStore.getState().activate(SAMPLE_LICENSE_KEY);
    // The held question is answered from now on with an older state.
    backend.failNext("license_status", { code: "internal", message: "late" });
    release();
    await first;
    expect(useLicenseStore.getState().status?.tier).toBe("pro");
  });
});
