import { screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { mockBackend, renderApp } from "@/test/render";

describe("database status", () => {
  it("says nothing when the database is fine", async () => {
    const backend = mockBackend();
    renderApp();
    await waitFor(() => expect(backend.callsOf("storage_status")).toHaveLength(1));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByText(/Changes will not be saved/)).toBeNull();
  });

  it("tells the user once that a damaged database was replaced, then records it as seen", async () => {
    const backend = mockBackend({
      storage: { health: "recoveredFromCorruption", persistent: true },
    });
    const { user } = renderApp();

    const dialog = await screen.findByRole("dialog", { name: "Your settings were reset" });
    // Who had switched it off has to know, before the app goes online again.
    await waitFor(() =>
      expect(dialog).toHaveTextContent("The daily check for updates is on again"),
    );
    expect(dialog).toHaveTextContent("was damaged and could not be read");
    // Not before the user has answered.
    expect(backend.callsOf("storage_acknowledge_recovery")).toEqual([]);

    await user.click(within(dialog).getByRole("button", { name: "OK" }));

    await waitFor(() => expect(backend.callsOf("storage_acknowledge_recovery")).toHaveLength(1));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("counts closing the notice with Escape as having read it", async () => {
    const backend = mockBackend({
      storage: { health: "recoveredFromCorruption", persistent: true },
    });
    const { user } = renderApp();
    await screen.findByRole("dialog");

    await user.keyboard("{Escape}");

    await waitFor(() => expect(backend.callsOf("storage_acknowledge_recovery")).toHaveLength(1));
  });

  it("keeps a banner up while nothing can be saved", async () => {
    const backend = mockBackend({ storage: { health: "temporaryUnavailable", persistent: false } });
    const { user } = renderApp();

    const banner = await screen.findByRole("alert");
    expect(banner).toHaveTextContent("Changes will not be saved this time.");
    expect(banner).toHaveTextContent("Your file has not been changed.");

    await user.click(screen.getByRole("link", { name: "Settings" }));
    expect(screen.getByRole("alert")).toHaveTextContent("Changes will not be saved this time.");
    expect(screen.getByText(/Settings are not being saved in this session/)).toBeInTheDocument();
    expect(backend.callsOf("storage_acknowledge_recovery")).toEqual([]);
  });

  it("says to update when the database is from a newer version", async () => {
    mockBackend({ storage: { health: "temporaryNewerDatabase", persistent: false } });
    renderApp();
    expect(await screen.findByRole("alert")).toHaveTextContent("newer version of the app");
  });
});
