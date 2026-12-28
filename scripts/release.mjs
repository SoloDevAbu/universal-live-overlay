// Guards and prepares builds of the installers. No dependencies.
//
//   node scripts/release.mjs check
//     Tauri runs this before it makes an installer (`beforeBundleCommand`).
//     It stops a build that must not reach a customer.
//
//   node scripts/release.mjs test-build BUILD-NUMBER OUTPUT-FOLDER
//     Turns this checkout into a test build: a version such as 0.1.0-test.7
//     that takes the owner's test license, and a license made for this one
//     run, which goes to OUTPUT-FOLDER for the check of the installer. Only on
//     a CI machine, because it changes files that must not be committed so.
//
// The steps to a release are in docs/RELEASE.md.
import { generateKeyPairSync } from "node:crypto";
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { issueLicenseKey, publicKeyText } from "./license-keys.mjs";

const CARGO = "Cargo.toml";
const TRUSTED_KEYS = "crates/ulo-license/trusted-keys.txt";
const CONFIG = "src-tauri/tauri.conf.json";

/** Written beside the key of a test build, so that it can never be released. */
const TEST_KEY_MARK = "# TEST BUILD ONLY";

/**
 * The public half of the key pair behind the owner's test license, which only
 * test builds accept. The license itself is not in this public repository, nor
 * in the files of a run, or anyone could unlock a test build. The private half
 * no longer exists.
 */
const TESTER_KEY = "69583ddc5dc5c96850a513daa3f0516954a9a6fe11ee89dbcdcd7ec0d20069e7";

/** The version line of `[workspace.package]`, the one place that has it. */
const VERSION_LINE = /(\[workspace\.package\][^[]*?\nversion = ")([^"]+)(")/;

export function versionOf(cargoToml) {
  const version = VERSION_LINE.exec(cargoToml)?.[2];
  if (!version) throw new Error(`${CARGO} has no version under [workspace.package].`);
  return version;
}

/**
 * What is wrong with releasing this checkout. `errors` stop the build,
 * `warnings` are for the person who makes the release.
 */
export function releaseProblems({ cargoToml, trustedKeys, config }) {
  const errors = [];
  const warnings = [];
  const isTest = /-test\./.test(versionOf(cargoToml));

  const lines = trustedKeys.split("\n").map((line) => line.trim());
  if (!lines.some((line) => /^[0-9a-f]{64}$/i.test(line))) {
    errors.push(
      `${TRUSTED_KEYS} holds no key, so the app would accept no license key. See docs/LICENSING.md.`,
    );
  }
  // The app takes no key at all when a line of the file is something else.
  if (lines.some((line) => line && !line.startsWith("#") && !/^[0-9a-f]{64}$/i.test(line))) {
    errors.push(`${TRUSTED_KEYS} has a line that is neither a key nor a comment.`);
  }
  const forTests = (line) => line.startsWith(TEST_KEY_MARK) || line.toLowerCase() === TESTER_KEY;
  if (!isTest && lines.some(forTests)) {
    errors.push(`${TRUSTED_KEYS} holds the key of a test build. Remove it.`);
  }

  const updater = config.plugins?.updater ?? {};
  if (!isTest && !(updater.pubkey?.trim() && updater.endpoints?.length)) {
    warnings.push(
      `${CONFIG} has no update key or server. Copies of this version can never update themselves. See docs/RELEASE.md.`,
    );
  }
  return { errors, warnings };
}

/** The files of a test build, and a license key made for it alone. */
export function testBuild({ cargoToml, trustedKeys }, buildNumber) {
  if (!/^\d+$/.test(buildNumber)) throw new Error("The build number has to be a number.");
  const version = `${versionOf(cargoToml)}-test.${buildNumber}`;
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  return {
    version,
    cargoToml: cargoToml.replace(VERSION_LINE, `$1${version}$3`),
    trustedKeys: `${trustedKeys.trimEnd()}\n${TEST_KEY_MARK}\n${TESTER_KEY}\n${publicKeyText(publicKey)}\n`,
    licenseKey: issueLicenseKey({ privateKey }).key,
  };
}

function main([command, ...args]) {
  const at = (path) => fileURLToPath(new URL(`../${path}`, import.meta.url));
  const read = (path) => readFileSync(at(path), "utf8");
  const files = () => ({ cargoToml: read(CARGO), trustedKeys: read(TRUSTED_KEYS) });

  if (command === "check") {
    const problems = releaseProblems({ ...files(), config: JSON.parse(read(CONFIG)) });
    const onGitHub = Boolean(process.env.GITHUB_ACTIONS);
    for (const text of problems.warnings) console.warn(`${onGitHub ? "::warning::" : ""}${text}`);
    for (const text of problems.errors) console.error(`${onGitHub ? "::error::" : ""}${text}`);
    if (problems.errors.length > 0) process.exitCode = 1;
    return;
  }
  if (command === "test-build" && args.length === 2) {
    if (!process.env.CI) throw new Error("Only for CI: this changes files of the checkout.");
    const [buildNumber, output] = args;
    const build = testBuild(files(), buildNumber);
    writeFileSync(at(CARGO), build.cargoToml);
    writeFileSync(at(TRUSTED_KEYS), build.trustedKeys);
    mkdirSync(output, { recursive: true });
    writeFileSync(join(output, "test-license-key.txt"), `${build.licenseKey}\n`);
    console.log(`Prepared test build ${build.version}.`);
    return;
  }
  throw new Error("Use: check | test-build BUILD-NUMBER OUTPUT-FOLDER");
}

// Node resolves links in the second path only. Without this the check would
// pass without having run in a checkout that is reached through a link.
if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
