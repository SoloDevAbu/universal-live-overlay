import { describe, expect, it } from "vitest";
import type { OverlayInfo } from "./bindings/OverlayInfo";
import { overlayFromInfo } from "./models";

const info: OverlayInfo = {
  id: 3,
  config: {
    name: "Chart",
    source: {
      target: { kind: "monitor", id: 1 },
      label: "Sample monitor 1",
      appName: "",
      stableKey: "sample-monitor-1",
    },
    crop: null,
    frame: { x: 48, y: 48, width: 480, height: 270 },
    opacityPercent: 80,
    clickThrough: true,
    alwaysOnTop: false,
    refreshRate: "fps60",
    showCursor: true,
    excludeFromCapture: false,
    visible: true,
  },
  state: "live",
  frozen: false,
  sourceSize: { width: 1920, height: 1080 },
  lostReason: null,
};

describe("overlayFromInfo", () => {
  it("carries over what the screens show", () => {
    expect(overlayFromInfo(info)).toEqual({
      id: "3",
      name: "Chart",
      sourceKind: "monitor",
      sourceLabel: "Sample monitor 1",
      state: "live",
      opacity: 80,
      clickThrough: true,
      alwaysOnTop: false,
      refreshRate: "fps60",
    });
  });

  it("calls a cropped monitor a region and leaves a cropped window a window", () => {
    const crop = { x: 0, y: 0, width: 100, height: 100 };
    const region = overlayFromInfo({ ...info, config: { ...info.config, crop } });
    expect(region.sourceKind).toBe("region");

    const source = { ...info.config.source, target: { kind: "window", id: 5 } as const };
    const window = overlayFromInfo({ ...info, config: { ...info.config, crop, source } });
    expect(window.sourceKind).toBe("window");
  });

  it("keeps the states the screens know", () => {
    for (const state of ["live", "frozen", "hidden", "sourceLost"] as const) {
      expect(overlayFromInfo({ ...info, state }).state).toBe(state);
    }
    expect(overlayFromInfo({ ...info, state: "created" }).state).toBe("live");
  });
});
