// Writes the notices of everything third-party that ships inside the app:
// every Rust crate linked into it on Windows or macOS and every npm package
// in the interface, with its license text. Most of those licenses ask for
// exactly that. The file is part of the installed app (Settings, About).
//
//   node scripts/third-party-notices.mjs           writes the file
//   node scripts/third-party-notices.mjs --check   fails when it is out of date
//
// Needs the crates and packages downloaded (cargo fetch, pnpm install).
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
export const NOTICES_FILE = join(root, "src-tauri", "THIRD_PARTY_NOTICES.txt");
const APP_CRATE = "universal-live-overlay";
const TARGETS = ["x86_64-pc-windows-msvc", "aarch64-apple-darwin"];

const MIT = (holder) => `MIT License

Copyright (c) ${holder}

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`;

const BSD_3 = (holder) => `Copyright (c) ${holder}

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.`;

/** What ships without being a crate or package of its own. */
const EXTRAS = [
  {
    name: "SQLite",
    version: "",
    license: "Public domain",
    link: "https://www.sqlite.org/copyright.html",
    texts: ["SQLite is in the public domain. Its authors have dedicated it to the public domain."],
  },
  {
    name: "Rust standard library",
    version: "",
    license: "MIT OR Apache-2.0",
    link: "https://github.com/rust-lang/rust",
    texts: [MIT("The Rust Project Contributors")],
  },
  {
    name: "Microsoft Edge WebView2 loader (Windows)",
    version: "",
    license: "BSD-3-Clause",
    link: "https://aka.ms/webview",
    texts: [BSD_3("Microsoft Corporation. All rights reserved.")],
  },
];

const run = (command, args) =>
  execFileSync(command, args, {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
    // pnpm is a script on Windows, which only a shell finds.
    shell: command === "pnpm" && process.platform === "win32",
  });

const tidy = (text) =>
  text
    .replace(/^\uFEFF/, "")
    .replace(/\r\n?/g, "\n")
    .split("\n")
    .map((line) => line.trimEnd())
    .join("\n")
    .replace(/\n{3,}/g, "\n\n")
    // Sources indent and blank-pad the first line differently.
    .replace(/^\n+|\n+$/g, "");

/** The license texts in a package's folder that apply to how the app uses it. */
export function licenseFiles(names, license) {
  const files = names.filter((name) => /^(un)?licen[cs]e|^copying|^copyright/i.test(name));
  const notices = names.filter((name) => /^notice/i.test(name));
  // With a choice between MIT and Apache-2.0 the app takes MIT. What applies
  // besides that choice ("AND") stays, and so does everything in doubt.
  const choice = /^\(?(MIT\s*(OR|\/)\s*Apache-2\.0|Apache-2\.0\s*(OR|\/)\s*MIT)\b/;
  const mit = files.some((name) => /mit/i.test(name));
  const chosen =
    mit && choice.test(license ?? "") ? files.filter((name) => !/apache/i.test(name)) : files;
  return [...chosen, ...notices].sort();
}

function textsOf(folder, license) {
  const names = readdirSync(folder).filter((name) => statSync(join(folder, name)).isFile());
  return licenseFiles(names, license)
    .map((name) => tidy(readFileSync(join(folder, name), "utf8")))
    .filter((text) => text.length > 0);
}

/** The texts for a package that names its license but ships no text of it. */
export function standardTexts(license, holder, known) {
  return license.split(/\s+AND\s+/).map((part) => {
    const ids = part.split(/\s+OR\s+|\//).map((id) => id.replace(/[()\s]/g, ""));
    if (ids.includes("MIT")) return MIT(holder);
    if (ids.includes("BSD-3-Clause")) return BSD_3(holder);
    const id = ids.find((each) => known[each]);
    if (!id) throw new Error(`no text for the license ${license}`);
    return known[id];
  });
}

/** Every crate the app links on `target`, not what only builds or tests it. */
function cratesFor(target) {
  const metadata = JSON.parse(
    run("cargo", ["metadata", "--format-version", "1", "--locked", "--filter-platform", target]),
  );
  const packages = new Map(metadata.packages.map((each) => [each.id, each]));
  const nodes = new Map(metadata.resolve.nodes.map((each) => [each.id, each]));
  const app = metadata.packages.find((each) => each.source === null && isApp(each));
  if (!app) throw new Error("the app's own crate was not found");
  const seen = new Set();
  const open = [app.id];
  while (open.length > 0) {
    const id = open.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    for (const dependency of nodes.get(id).deps) {
      if (dependency.dep_kinds.some(({ kind }) => kind === null)) open.push(dependency.pkg);
    }
  }
  // The project's own crates have no source.
  return [...seen].map((id) => packages.get(id)).filter((each) => each.source !== null);
}

const isApp = (crate) =>
  crate.targets.some((target) => target.kind.includes("bin") && target.name === APP_CRATE);

function crates() {
  const found = new Map();
  for (const target of TARGETS) {
    for (const crate of cratesFor(target)) found.set(`${crate.name} ${crate.version}`, crate);
  }
  return [...found.values()].map((crate) => ({
    name: crate.name,
    version: crate.version,
    license: crate.license ?? "see text",
    link: crate.repository ?? `https://crates.io/crates/${crate.name}`,
    holder: crate.authors.length > 0 ? crate.authors.join(", ") : `the ${crate.name} authors`,
    texts: textsOf(dirname(crate.manifest_path), crate.license),
  }));
}

function npmPackages() {
  const byLicense = JSON.parse(run("pnpm", ["licenses", "list", "--prod", "--json"]));
  const packages = Object.values(byLicense).flat();
  // Its base styles are part of the interface, although it only builds it.
  const tailwind = join(root, "node_modules", "tailwindcss");
  const manifest = JSON.parse(readFileSync(join(tailwind, "package.json"), "utf8"));
  packages.push({ ...manifest, versions: [manifest.version], paths: [tailwind] });
  return packages.flatMap((each) =>
    each.versions.map((version, index) => ({
      name: each.name,
      version,
      license: each.license,
      link: each.homepage ?? `https://www.npmjs.com/package/${each.name}`,
      holder: typeof each.author === "string" ? each.author : `the ${each.name} authors`,
      texts: textsOf(each.paths[index] ?? each.paths[0], each.license),
    })),
  );
}

export function compose(entries) {
  const known = {};
  for (const [id, mark] of [
    ["Apache-2.0", /Apache License\s+Version 2\.0/],
    ["MPL-2.0", /^Mozilla Public License Version 2\.0/],
  ]) {
    known[id] = entries.flatMap((each) => each.texts).find((text) => mark.test(text));
  }
  // By code point, so that every machine writes the same file.
  const order = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
  const sorted = [...entries].sort((a, b) =>
    order(`${a.name.toLowerCase()} ${a.version}`, `${b.name.toLowerCase()} ${b.version}`),
  );
  const users = new Map();
  for (const entry of sorted) {
    const texts =
      entry.texts.length > 0 ? entry.texts : standardTexts(entry.license, entry.holder, known);
    for (const text of texts) {
      users.set(text, [...(users.get(text) ?? []), `${entry.name} ${entry.version}`.trim()]);
    }
  }
  const line = "=".repeat(78);
  return `${[
    "THIRD-PARTY SOFTWARE IN UNIVERSAL LIVE OVERLAY",
    "",
    "Universal Live Overlay contains the software listed here, under the licenses",
    "named beside it. Where a choice of licenses is offered, the most permissive one",
    "is used. The license texts follow the list.",
    "",
    "Software under the Mozilla Public License 2.0 is included without changes. Its",
    "source code is available at the address beside it.",
    "",
    "Written by scripts/third-party-notices.mjs. Do not edit.",
    "",
    line,
    "",
    ...sorted.map(
      (each) => `${`${each.name} ${each.version}`.trim()}\n    ${each.license}, ${each.link}`,
    ),
    "",
    ...[...users].flatMap(([text, names]) => [line, `Used by: ${names.join(", ")}`, "", text, ""]),
  ].join("\n")}`;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const notices = compose([...EXTRAS, ...crates(), ...npmPackages()]);
  if (process.argv.includes("--check")) {
    const current = existsSync(NOTICES_FILE)
      ? readFileSync(NOTICES_FILE, "utf8").replace(/\r\n/g, "\n")
      : "";
    if (current !== notices) {
      const before = new Set(current.split("\n"));
      const changed = notices.split("\n").filter((each) => !before.has(each));
      console.error("The third-party notices are out of date. New lines, for example:");
      for (const each of changed.slice(0, 10)) console.error(`  ${each}`);
      console.error("Run `node scripts/third-party-notices.mjs` and commit the result.");
      process.exit(1);
    }
    console.log("The third-party notices are up to date.");
  } else {
    writeFileSync(NOTICES_FILE, notices);
    console.log(`Wrote ${NOTICES_FILE}.`);
  }
}
