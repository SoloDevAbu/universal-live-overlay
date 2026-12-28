// Fails when something the user downloads is larger than budgets.json allows.
//
//   node scripts/check-budgets.mjs interface dist
//   node scripts/check-budgets.mjs installer <file.exe or file.dmg>
//
// The third budget, the time a start of the app may take, is checked by the
// end-to-end test (scripts/e2e-smoke.mjs). Why these numbers: docs/CI.md.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { extname, join, resolve } from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

export const budgets = JSON.parse(
  readFileSync(join(import.meta.dirname, "../budgets.json"), "utf8"),
);

/** Bytes in a file, or in all files below a folder. */
export function sizeOf(path) {
  const about = statSync(path);
  if (!about.isDirectory()) return about.size;
  return readdirSync(path).reduce((sum, name) => sum + sizeOf(join(path, name)), 0);
}

const SYSTEMS = { ".exe": "windows", ".dmg": "macos" };

/** What `path` weighs and what it may, in the unit of the budget. */
export function check(kind, path) {
  if (kind === "interface") {
    return { size: sizeOf(path) / 1000, budget: budgets.interfaceKB, unit: "KB" };
  }
  const system = SYSTEMS[extname(path)];
  if (kind !== "installer" || !system) throw new Error(`no budget for ${kind} ${path}`);
  return { size: sizeOf(path) / 1e6, budget: budgets.installerMB[system], unit: "MB" };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [kind, path] = process.argv.slice(2);
  if (!path) {
    console.error("usage: node scripts/check-budgets.mjs <interface|installer> <path>");
    process.exit(2);
  }
  const { size, budget, unit } = check(kind, path);
  console.log(`The ${kind} is ${size.toFixed(1)} ${unit}. Its budget is ${budget} ${unit}.`);
  if (size > budget) {
    console.error("Over budget. Find out what grew before raising the number in budgets.json.");
    process.exit(1);
  }
}
