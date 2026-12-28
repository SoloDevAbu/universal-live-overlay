import { execFileSync } from "node:child_process";
import { generateKeyPairSync } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { issueLicenseKey, publicKeyText, readLicenseKey } from "./license-keys.mjs";

const { privateKey, publicKey } = generateKeyPairSync("ed25519");
const publicText = publicKeyText(publicKey);
const vectors = JSON.parse(
  readFileSync(join(import.meta.dirname, "../crates/ulo-license/tests/vectors.json"), "utf8"),
);

describe("license keys", () => {
  it("reads back what it issued", () => {
    const issued = issueLicenseKey({
      privateKey,
      number: 0x0123456789abcdefn,
      issuedAt: new Date("2027-01-02T03:04:05Z"),
    });
    expect(issued.key).toMatch(/^ULO1(-[0-9A-HJKMNP-TV-Z]{8}){16}$/);
    expect(readLicenseKey(issued.key, publicText)).toEqual({
      number: "0123-4567-89AB-CDEF",
      devices: 2,
      issuedAt: Date.UTC(2027, 0, 2, 3, 4, 5) / 1000,
    });
  });

  it("gives every key its own purchase number", () => {
    const numbers = Array.from({ length: 20 }, () => issueLicenseKey({ privateKey }).number);
    expect(new Set(numbers).size).toBe(20);
  });

  it("accepts lower case, line breaks and look-alike letters", () => {
    const { key } = issueLicenseKey({ privateKey });
    const typed = key.toLowerCase().replaceAll("-", " \n");
    const body = typed.slice(4).replaceAll("0", "o").replaceAll("1", "l");
    expect(readLicenseKey(typed.slice(0, 4) + body, publicText)).toBeDefined();
  });

  it("refuses a changed key and one signed by somebody else", () => {
    const { key } = issueLicenseKey({ privateKey });
    for (const position of [6, 20, 60, 140]) {
      if (key[position] === "-") continue;
      const other = key[position] === "7" ? "8" : "7";
      const changed = key.slice(0, position) + other + key.slice(position + 1);
      expect(readLicenseKey(changed, publicText)).toBeUndefined();
    }
    expect(readLicenseKey(key.slice(0, -1), publicText)).toBeUndefined();
    const stranger = generateKeyPairSync("ed25519").privateKey;
    const forged = issueLicenseKey({ privateKey: stranger }).key;
    expect(readLicenseKey(forged, publicText)).toBeUndefined();
  });

  it("refuses to sign with another kind of key or for no device", () => {
    const rsa = generateKeyPairSync("rsa", { modulusLength: 2048 }).privateKey;
    expect(() => issueLicenseKey({ privateKey: rsa })).toThrow(/Ed25519/);
    expect(() => issueLicenseKey({ privateKey, devices: 0 })).toThrow(/between 1 and 255/);
  });

  // The app's own check reads the same file (crates/ulo-license/tests/vectors.rs).
  it("agrees with the app on the shared examples", () => {
    expect(vectors.keys.length).toBeGreaterThan(0);
    for (const { key, number, devices, issuedAt } of vectors.keys) {
      expect(readLicenseKey(key, vectors.publicKey)).toEqual({ number, devices, issuedAt });
    }
  });
});

describe("the command line", () => {
  const script = join(import.meta.dirname, "license-keys.mjs");
  const run = (...args) =>
    execFileSync(process.execPath, [script, ...args], { encoding: "utf8", stdio: "pipe" });
  let folder;
  beforeEach(() => {
    folder = mkdtempSync(join(tmpdir(), "ulo-license-"));
  });
  afterEach(() => {
    rmSync(folder, { recursive: true });
  });

  it("makes a key pair, issues with it and checks the result", () => {
    const file = join(folder, "private.pem");
    const publicHex = /^[0-9a-f]{64}$/m.exec(run("keypair", "--out", file))?.[0];
    expect(publicHex).toBeDefined();
    if (process.platform !== "win32") expect(statSync(file).mode & 0o777).toBe(0o600);

    const lines = run("issue", "--key", file, "--count", "2").trim().split("\n");
    expect(lines).toHaveLength(2);
    const [number, key] = lines[0].split("\t");
    expect(run("check", "--public", publicHex, key)).toContain(number);
    expect(() => run("check", "--public", publicText, key)).toThrow(/not genuine/);
  });

  it("never overwrites a private key", () => {
    const file = join(folder, "private.pem");
    run("keypair", "--out", file);
    const before = readFileSync(file, "utf8");
    expect(() => run("keypair", "--out", file)).toThrow();
    expect(readFileSync(file, "utf8")).toBe(before);
  });
});
