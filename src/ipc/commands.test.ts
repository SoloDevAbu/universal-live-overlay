import { describe, expect, it } from "vitest";
import { isCommandError } from "./commands";

describe("isCommandError", () => {
  it("accepts the error shape commands return", () => {
    expect(isCommandError({ code: "internal", message: "boom" })).toBe(true);
  });

  it("rejects everything else", () => {
    expect(isCommandError(null)).toBe(false);
    expect(isCommandError("boom")).toBe(false);
    expect(isCommandError(new Error("boom"))).toBe(false);
    expect(isCommandError({ code: 1, message: "boom" })).toBe(false);
  });
});
