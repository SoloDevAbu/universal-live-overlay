import { screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { mockBackend, renderApp } from "@/test/render";

const TEXT = /Your last layout was left closed/;

describe("notice about a layout that was left closed", () => {
  it("stays until the user has read it", async () => {
    mockBackend({ layoutsLeftClosed: true });
    const { user } = renderApp("/");
    expect(await screen.findByText(TEXT)).toBeInTheDocument();
    await user.click(screen.getByRole("link", { name: "Settings" }));
    expect(screen.getByText(TEXT)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText(TEXT)).toBeNull();
  });

  it("leads to the layouts", async () => {
    mockBackend({ layoutsLeftClosed: true });
    const { user } = renderApp("/");
    await user.click(await screen.findByRole("link", { name: "Show layouts" }));
    expect(screen.getByRole("heading", { level: 1, name: "Saved layouts" })).toBeInTheDocument();
    expect(screen.queryByText(TEXT)).toBeNull();
  });

  it("waits until the live preview is gone", async () => {
    mockBackend({ layoutsLeftClosed: true });
    const { user } = renderApp("/capture");
    await screen.findByRole("heading", { level: 1, name: "New capture" });
    expect(screen.queryByText(TEXT)).toBeNull();
    await user.click(screen.getByRole("link", { name: "Home" }));
    expect(await screen.findByText(TEXT)).toBeInTheDocument();
  });

  it("says nothing after an ordinary start", async () => {
    const backend = mockBackend();
    renderApp("/");
    await waitFor(() => expect(backend.callsOf("layouts_left_closed")).toHaveLength(1));
    expect(screen.queryByText(TEXT)).toBeNull();
  });
});
