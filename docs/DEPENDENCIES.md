# Dependencies and licenses

The app is sold as a closed-source product, so every dependency that ships inside it must
allow that.

## Policy

- Allowed: MIT, Apache-2.0, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, 0BSD, Unlicense, CC0-1.0,
  BSL-1.0, Unicode-3.0, and for npm also BlueOak-1.0.0.
- Allowed with a condition: **MPL-2.0**, unmodified only. It is file-level copyleft, so
  shipping it inside a closed app is fine, but if we ever patch such a crate the patched
  files must be published. Tauri itself requires these crates.
- Not allowed: GPL, AGPL, LGPL (when statically linked), SSPL, "non-commercial" or
  "source-available" licenses, and anything with no license.
- Prefer official OS APIs and mature, maintained libraries. Avoid heavy runtimes.
- Development tools that are not shipped (test runners, linters) are not restricted.

Enforced in CI by `cargo deny check licenses bans sources` (`deny.toml`) and
`pnpm check:licenses` (`scripts/check-licenses.mjs`). Adding a license to either allowlist
needs a line here saying why it is safe to sell with.

## Direct dependencies that ship in the app

| Dependency | Used for | License |
|---|---|---|
| tauri, tauri-build | Desktop framework, tray icon (feature `tray-icon`) | MIT OR Apache-2.0 |
| tauri-plugin-global-shortcut | Global keyboard shortcuts (wraps global-hotkey, same project) | MIT OR Apache-2.0 |
| auto-launch | Launch at sign-in (registry entry on Windows, launch agent on macOS) | MIT |
| tauri-plugin-single-instance | A second start shows the running app instead | MIT OR Apache-2.0 |
| tauri-plugin-updater | Asks the update server, checks signatures, runs the installer | MIT OR Apache-2.0 |
| open | Opens the log folder, the license texts and the system's privacy settings | MIT |
| dunce | Short form of Windows paths, which the system's shell needs | CC0-1.0 OR MIT-0 OR Apache-2.0 |
| serde, serde_json | Serialization | MIT OR Apache-2.0 |
| thiserror | Error types | MIT OR Apache-2.0 |
| tracing, tracing-subscriber | Logging, and the log file | MIT |
| ts-rs | TypeScript types generated from Rust | MIT |
| rusqlite | SQLite access | MIT |
| SQLite (bundled by rusqlite) | Database engine | Public domain |
| rusqlite_migration | Schema migrations | Apache-2.0 |
| windows, windows-numerics | Windows APIs and their matrix type (same project) | MIT OR Apache-2.0 |
| objc2, block2, dispatch2 | Objective-C runtime, blocks and dispatch queues on macOS | MIT (objc2, block2); Zlib OR Apache-2.0 OR MIT (dispatch2) |
| objc2-foundation | macOS Foundation | MIT |
| objc2-app-kit, objc2-screen-capture-kit, objc2-metal, objc2-quartz-core, objc2-core-foundation, objc2-core-graphics, objc2-core-media, objc2-core-video, objc2-io-surface | macOS windows, capture and GPU rendering APIs | Zlib OR Apache-2.0 OR MIT |
| libc | System calls on macOS | MIT OR Apache-2.0 |
| ed25519-dalek | Checks the signature of license keys | BSD-3-Clause |
| data-encoding | The base32 text form of license keys | MIT |
| rmcp | The Model Context Protocol, which AI agents speak (official Rust SDK) | Apache-2.0 |
| tokio, tokio-util | Runs the channel to AI agents; already part of Tauri | MIT |
| interprocess | Named pipes on Windows and Unix sockets on macOS | 0BSD OR Apache-2.0 |
| hmac, sha2 | Prove that both ends of the channel know the agent's key | MIT OR Apache-2.0 |
| getrandom | Random numbers from the system for the keys of agents | MIT OR Apache-2.0 |
| dirs | Finds the app's data folder in the helper of AI agents, as Tauri does | MIT OR Apache-2.0 |
| react, react-dom | UI | MIT |
| @tauri-apps/api | Frontend side of IPC | MIT OR Apache-2.0 |
| react-router | Navigation between screens | MIT |
| zustand | Frontend state stores | MIT |
| radix-ui | Accessible, unstyled UI primitives (dialog, select, slider, ...) | MIT |
| lucide-react | Icons | ISC |

Transitive dependencies are covered by the automated checks.

## Third-party notices

Most of these licenses ask that their text comes with the app. `src-tauri/THIRD_PARTY_NOTICES.txt`
holds the licenses of every crate linked into the app on either system, of every npm package in
the interface, and of SQLite, the Rust standard library and the WebView2 loader. It is bundled
with the app and opened from Settings.

`node scripts/third-party-notices.mjs` writes it. Run that after any change to `Cargo.lock` or
`pnpm-lock.yaml` and commit the result: the Windows leg of CI fails when the file is out of date.
A package that ships no license text gets the standard text of the license it names. One with a
license the script has no text for makes it fail.

Audit of 2026-12-28: no known vulnerability, no yanked crate, no license outside the policy.

## Development-only tools

Vite, Vitest, TypeScript, Tailwind CSS, Biome, Testing Library, jsdom, Tauri CLI, cargo-deny,
proptest (property tests of the snapping, drag and zoom arithmetic in `ulo-core`; MIT or Apache-2.0),
getrandom (throwaway signing keys in tests; MIT or Apache-2.0),
minisign (signs the update packages that tests offer; MIT),
axe-core (accessibility rules in the frontend tests; MPL-2.0, unmodified and not shipped).
`ulo-bench` (the benchmark harness) is a development tool and is not shipped.
