import { mockIPC } from "@tauri-apps/api/mocks";
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { App } from "./App";
import type { AppInfo, CommandError } from "./ipc/commands";

const info: AppInfo = {
  version: "0.1.0",
  platform: "windows",
  arch: "x86_64",
  captureSupported: true,
  schemaVersion: 1,
};

describe("App", () => {
  it("shows app details returned by the native side", async () => {
    mockIPC((command) => {
      if (command === "app_info") return info;
      throw new Error(`unexpected command: ${command}`);
    });

    render(<App />);

    expect(screen.getByRole("status")).toHaveTextContent("Starting");
    expect(await screen.findByText("Windows (x86_64)")).toBeInTheDocument();
    expect(screen.getByText("0.1.0")).toBeInTheDocument();
    expect(screen.getByText("Available")).toBeInTheDocument();
  });

  it("explains when capture is unavailable", async () => {
    mockIPC(() => ({ ...info, platform: "other", captureSupported: false }));

    render(<App />);

    expect(await screen.findByText("Not available on this system")).toBeInTheDocument();
    expect(screen.getByText(/Unsupported system/)).toBeInTheDocument();
  });

  it("shows the native error message when startup fails", async () => {
    const failure: CommandError = {
      code: "storage",
      message: "Could not read the settings database.",
    };
    mockIPC(() => {
      throw failure;
    });

    render(<App />);

    expect(await screen.findByRole("alert")).toHaveTextContent(failure.message);
  });
});
