import { describe, expect, it } from "vitest";
import { shortcutFromEvent, shortcutKeys, shortcutSpoken } from "./shortcut";

function press(
  code: string,
  modifiers: Partial<Record<"ctrl" | "alt" | "shift" | "meta", boolean>>,
) {
  return {
    code,
    ctrlKey: modifiers.ctrl ?? false,
    altKey: modifiers.alt ?? false,
    shiftKey: modifiers.shift ?? false,
    metaKey: modifiers.meta ?? false,
  };
}

describe("shortcutFromEvent", () => {
  it("puts modifiers in a fixed order before the key", () => {
    expect(shortcutFromEvent(press("KeyH", { shift: true, ctrl: true, alt: true }))).toBe(
      "Ctrl+Alt+Shift+H",
    );
    expect(shortcutFromEvent(press("Digit4", { meta: true }))).toBe("Meta+4");
    expect(shortcutFromEvent(press("ArrowUp", { ctrl: true }))).toBe("Ctrl+Up");
  });

  it("is incomplete while only modifiers are held", () => {
    expect(shortcutFromEvent(press("ControlLeft", { ctrl: true }))).toBeNull();
    expect(shortcutFromEvent(press("ShiftRight", { shift: true, ctrl: true }))).toBeNull();
  });

  it("rejects keys that would block typing", () => {
    expect(shortcutFromEvent(press("KeyA", {}))).toBeNull();
    expect(shortcutFromEvent(press("KeyA", { shift: true }))).toBeNull();
  });

  it("accepts a function key on its own", () => {
    expect(shortcutFromEvent(press("F9", {}))).toBe("F9");
    expect(shortcutFromEvent(press("F9", { shift: true }))).toBe("Shift+F9");
  });

  it("rejects keys it has no name for", () => {
    expect(shortcutFromEvent(press("AudioVolumeUp", { ctrl: true }))).toBeNull();
  });
});

describe("shortcut presentation", () => {
  it("uses each system's key names", () => {
    expect(shortcutKeys("Ctrl+Alt+Meta+H", false)).toEqual(["Ctrl", "Alt", "Win", "H"]);
    expect(shortcutKeys("Ctrl+Alt+Shift+Meta+H", true)).toEqual(["⌃", "⌥", "⇧", "⌘", "H"]);
  });

  it("has a spoken form", () => {
    expect(shortcutSpoken("Ctrl+Shift+H", false)).toBe("Control plus Shift plus H");
    expect(shortcutSpoken("Alt+Meta+F2", true)).toBe("Option plus Command plus F2");
  });
});
