import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { budgets, check, sizeOf } from "./check-budgets.mjs";

let folder;
beforeEach(() => {
  folder = mkdtempSync(join(tmpdir(), "ulo-budgets-"));
});
afterEach(() => rmSync(folder, { recursive: true, force: true }));

describe("size budgets", () => {
  it("adds up every file of the interface", () => {
    mkdirSync(join(folder, "assets"));
    writeFileSync(join(folder, "index.html"), "x".repeat(500));
    writeFileSync(join(folder, "assets", "index.js"), "x".repeat(1500));
    expect(sizeOf(folder)).toBe(2000);
    expect(check("interface", folder)).toEqual({
      size: 2,
      budget: budgets.interfaceKB,
      unit: "KB",
    });
  });

  it("holds an installer to the budget of its system", () => {
    for (const [name, system] of [
      ["setup.exe", "windows"],
      ["app.dmg", "macos"],
    ]) {
      const file = join(folder, name);
      writeFileSync(file, "x".repeat(1000));
      expect(check("installer", file).budget).toBe(budgets.installerMB[system]);
    }
    expect(() => check("installer", join(folder, "app.zip"))).toThrow("no budget");
  });
});
