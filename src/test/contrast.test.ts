/**
 * The contrast of the design tokens, read from styles.css: text needs 4.5 to
 * 1 against what it stands on, and the edges and fills that show what a
 * control is and which state it has need 3 to 1 (WCAG 2.2, AA).
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync("src/styles.css", "utf8");

/** The tokens inside the first block that starts with `selector`. */
function tokens(selector: string): Record<string, string> {
  const start = css.indexOf(`${selector} {`);
  expect(start, selector).toBeGreaterThan(-1);
  const block = css.slice(start, css.indexOf("}", start));
  return Object.fromEntries(
    [...block.matchAll(/--ulo-([\w-]+):\s*(#[0-9a-f]{6});/g)].map(([, name, value]) => [
      name,
      value,
    ]),
  );
}

function luminance(hex: string): number {
  const [r = 0, g = 0, b = 0] = [1, 3, 5].map((at) => {
    const channel = Number.parseInt(hex.slice(at, at + 2), 16) / 255;
    return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(one: string, other: string): number {
  const [light = 0, dark = 0] = [luminance(one), luminance(other)].sort((a, b) => b - a);
  return (light + 0.05) / (dark + 0.05);
}

const light = tokens(":root");
const themes = { light, dark: { ...light, ...tokens(':root[data-theme="dark"]') } };

const SURFACES = ["surface", "surface-raised", "surface-sunken", "surface-hover"];
const TEXT_PAIRS = [
  ...SURFACES.flatMap((surface) => [
    ["text", surface],
    ["muted", surface],
  ]),
  ["accent", "accent-soft"],
  ["accent", "surface-raised"],
  ["accent-contrast", "accent"],
  ["accent-contrast", "accent-hover"],
  ["danger-contrast", "danger"],
  ...["danger", "success", "warning"].flatMap((tone) => [
    [tone, "surface"],
    [tone, "surface-raised"],
  ]),
];
const CONTROL_PAIRS = [
  ["control", "surface"],
  ["control", "surface-raised"],
  ["accent", "surface"],
];

describe.each(Object.entries(themes))("the %s colours", (_name, theme) => {
  const pick = (name: string) => theme[name] ?? expect.fail(`no token --ulo-${name}`);

  it.each(TEXT_PAIRS)("%s is readable on %s", (text = "", background = "") => {
    expect(contrast(pick(text), pick(background))).toBeGreaterThanOrEqual(4.5);
  });

  it.each(CONTROL_PAIRS)("%s stands out on %s", (part = "", background = "") => {
    expect(contrast(pick(part), pick(background))).toBeGreaterThanOrEqual(3);
  });
});

it("the system's dark mode and the dark choice have the same colours", () => {
  expect(tokens(':root:not([data-theme="light"])')).toEqual(tokens(':root[data-theme="dark"]'));
});
