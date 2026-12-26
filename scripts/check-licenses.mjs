// Fails when a JavaScript dependency that ships inside the app uses a license
// that is not on the allowlist. Only production dependencies are checked,
// because development tools are not distributed. The Rust side is covered by
// cargo-deny (see deny.toml). Policy: docs/DEPENDENCIES.md.
import { execFileSync } from "node:child_process";

// Licenses that allow selling a closed-source app without publishing its code.
const ALLOWED = new Set([
  "MIT",
  "Apache-2.0",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "ISC",
  "0BSD",
  "Zlib",
  "Unlicense",
  "CC0-1.0",
  "BlueOak-1.0.0",
]);

/** A dual-licensed package ("A OR B") passes when any one choice is allowed. */
function isAllowed(expression) {
  return expression
    .replace(/[()]/g, "")
    .split(/\s+OR\s+/i)
    .some((choice) => choice.split(/\s+AND\s+/i).every((id) => ALLOWED.has(id.trim())));
}

const output = execFileSync("pnpm", ["licenses", "list", "--prod", "--json"], {
  encoding: "utf8",
  shell: process.platform === "win32",
});
const byLicense = JSON.parse(output);

const rejected = [];
let count = 0;
for (const [license, packages] of Object.entries(byLicense)) {
  for (const pkg of packages) {
    count += 1;
    if (!isAllowed(license)) rejected.push(`${pkg.name} (${license})`);
  }
}

if (rejected.length > 0) {
  console.error("Dependencies with a license that is not allowed:");
  for (const line of rejected) console.error(`  - ${line}`);
  console.error("See docs/DEPENDENCIES.md before adding a license to the allowlist.");
  process.exit(1);
}
console.log(`License check passed for ${count} production packages.`);
