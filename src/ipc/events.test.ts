import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { describe, expect, it, vi } from "vitest";
import { makeOverlayInfo } from "@/test/render";
import { onIpcEvent } from "./events";

/** Lets the asynchronous subscription settle. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("onIpcEvent", () => {
  it("delivers the payload of each event", async () => {
    mockIPC(() => {}, { shouldMockEvents: true });
    const handler = vi.fn();
    onIpcEvent("overlays:changed", handler);
    await settle();

    const overlays = [makeOverlayInfo()];
    await emit("overlays:changed", overlays);

    expect(handler).toHaveBeenCalledExactlyOnceWith(overlays);
  });

  it("stops delivering after unsubscribing", async () => {
    mockIPC(() => {}, { shouldMockEvents: true });
    const handler = vi.fn();
    const stop = onIpcEvent("overlays:changed", handler);
    await settle();
    stop();

    await emit("overlays:changed", []);

    expect(handler).not.toHaveBeenCalled();
  });

  it("stops even when unsubscribed before the subscription is ready", async () => {
    mockIPC(() => {}, { shouldMockEvents: true });
    const handler = vi.fn();
    onIpcEvent("overlays:changed", handler)();
    await settle();

    await emit("overlays:changed", []);

    expect(handler).not.toHaveBeenCalled();
  });

  it("does nothing without a native side", () => {
    const handler = vi.fn();
    expect(() => onIpcEvent("overlays:changed", handler)()).not.toThrow();
  });
});
