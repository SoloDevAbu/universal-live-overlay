import { describe, expect, it } from "vitest";
import { compose, licenseFiles, standardTexts } from "./third-party-notices.mjs";

const entry = (name, license, texts) => ({
  name,
  version: "1.0.0",
  license,
  link: `https://example.com/${name}`,
  holder: `the ${name} authors`,
  texts,
});

describe("third-party notices", () => {
  it("takes the license texts and notices of a package, and nothing else", () => {
    const names = ["LICENSE-MIT", "LICENSE-APACHE", "NOTICE", "README.md", "lib.rs", "COPYRIGHT"];
    expect(licenseFiles(names, "Apache-2.0")).toEqual([
      "COPYRIGHT",
      "LICENSE-APACHE",
      "LICENSE-MIT",
      "NOTICE",
    ]);
    expect(licenseFiles(names, "MIT OR Apache-2.0")).toEqual([
      "COPYRIGHT",
      "LICENSE-MIT",
      "NOTICE",
    ]);
    // The choice does not touch what applies besides it.
    expect(
      licenseFiles(
        ["LICENSE-APACHE", "LICENSE-MIT", "LICENSE-UNICODE"],
        "(MIT OR Apache-2.0) AND Unicode-3.0",
      ),
    ).toEqual(["LICENSE-MIT", "LICENSE-UNICODE"]);
    // Both apply: neither may be left out.
    expect(licenseFiles(names, "MIT AND Apache-2.0")).toContain("LICENSE-APACHE");
    expect(licenseFiles(["license.txt"], "MIT OR Apache-2.0")).toEqual(["license.txt"]);
  });

  it("names every package once and each text once with all who use it", () => {
    const text = compose([
      entry("zebra", "MIT", ["The same text."]),
      entry("apple", "MIT", ["The same text."]),
      entry("mango", "ISC", ["Another text."]),
    ]);
    expect(text.indexOf("apple 1.0.0")).toBeLessThan(text.indexOf("zebra 1.0.0"));
    expect(text.split("The same text.")).toHaveLength(2);
    expect(text).toContain("Used by: apple 1.0.0, zebra 1.0.0");
    expect(text).toContain("ISC, https://example.com/mango");
  });

  it("gives a package without a text the one of its license, and never leaves it out", () => {
    expect(compose([entry("bare", "MIT", [])])).toContain("Copyright (c) the bare authors");
    const mozilla = "Mozilla Public License Version 2.0\n==================================";
    const text = compose([entry("bare", "MPL-2.0", []), entry("full", "MPL-2.0", [mozilla])]);
    expect(text).toContain("Used by: bare 1.0.0, full 1.0.0");
    expect(() => standardTexts("Strange-1.0", "nobody", {})).toThrow("Strange-1.0");
    expect(() => standardTexts("MIT AND Strange-1.0", "nobody", {})).toThrow("Strange-1.0");
  });
});
