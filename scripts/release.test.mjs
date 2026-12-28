import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { readLicenseKey } from "./license-keys.mjs";
import { releaseProblems, testBuild, versionOf } from "./release.mjs";

const read = (path) => readFileSync(join(import.meta.dirname, "..", path), "utf8");
const cargoToml = read("Cargo.toml");
const emptyKeys = "# Public keys\n# no key yet\n";
const realKeys = `# Public keys\n${"ab".repeat(32)}\n`;
const config = {
  plugins: { updater: { pubkey: "key", endpoints: ["https://example.com/latest.json"] } },
};

describe("the check before an installer is made", () => {
  it("passes a checkout that is ready", () => {
    expect(releaseProblems({ cargoToml, trustedKeys: realKeys, config })).toEqual({
      errors: [],
      warnings: [],
    });
  });

  it.skipIf(process.platform === "win32")("also runs in a checkout reached through a link", () => {
    const folder = mkdtempSync(join(tmpdir(), "ulo-link-"));
    try {
      symlinkSync(join(import.meta.dirname, ".."), join(folder, "checkout"));
      const script = join(folder, "checkout", "scripts", "release.mjs");
      const { status, stderr } = spawnSync(process.execPath, [script, "no such command"], {
        encoding: "utf8",
      });
      expect(stderr).toContain("Use: check");
      expect(status).toBe(1);
    } finally {
      rmSync(folder, { recursive: true });
    }
  });

  it("refuses an app that would accept no license key", () => {
    const { errors } = releaseProblems({ cargoToml, trustedKeys: emptyKeys, config });
    expect(errors).toHaveLength(1);
    expect(errors[0]).toContain("holds no key");
  });

  it("does not take a key that is commented out for a key", () => {
    const trustedKeys = `# ${"ab".repeat(32)}\n`;
    expect(releaseProblems({ cargoToml, trustedKeys, config }).errors).toHaveLength(1);
  });

  it("refuses a line that would make the app drop every key", () => {
    const trustedKeys = `${realKeys}not a key\n`;
    expect(releaseProblems({ cargoToml, trustedKeys, config }).errors).toHaveLength(1);
  });

  it("warns about a version that could never update itself", () => {
    const without = { plugins: { updater: { pubkey: "", endpoints: [] } } };
    const { errors, warnings } = releaseProblems({
      cargoToml,
      trustedKeys: realKeys,
      config: without,
    });
    expect(errors).toEqual([]);
    expect(warnings).toHaveLength(1);
  });
});

describe("a test build", () => {
  const build = testBuild({ cargoToml, trustedKeys: emptyKeys }, "7");

  it("says in its version what it is, and changes nothing else in the file", () => {
    const version = versionOf(cargoToml);
    expect(build.version).toBe(`${version}-test.7`);
    expect(versionOf(build.cargoToml)).toBe(build.version);
    expect(build.cargoToml.replace(build.version, version)).toBe(cargoToml);
  });

  it("accepts the license key made for its check", () => {
    const publicKey = build.trustedKeys.trim().split("\n").at(-1);
    expect(readLicenseKey(build.licenseKey, publicKey).devices).toBe(2);
  });

  it("passes the check, but its key cannot be released", () => {
    const { trustedKeys } = build;
    expect(releaseProblems({ cargoToml: build.cargoToml, trustedKeys, config }).errors).toEqual([]);
    expect(releaseProblems({ cargoToml, trustedKeys, config }).errors).toHaveLength(1);
  });

  it("cannot pass its key on without the mark either", () => {
    const trustedKeys = build.trustedKeys.replace(/^# TEST.*$/m, "");
    expect(releaseProblems({ cargoToml, trustedKeys, config }).errors).toHaveLength(1);
  });

  it("needs a build number", () => {
    expect(() => testBuild({ cargoToml, trustedKeys: emptyKeys }, "7; rm")).toThrow();
  });
});
