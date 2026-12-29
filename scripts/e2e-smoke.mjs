// End-to-end smoke test of the real desktop app on Windows.
//
// It starts the app's debug build, drives its window through the WebDriver
// protocol and walks the main flow against the real capture engine, with the
// app cut off from the network and under the content security policy of the
// released app: the introduction, unlock Pro with a license key, list the
// sources, preview a monitor, create an overlay, freeze it, remove it, and
// check that a setting survives a reload. An AI agent then works with the app
// through the real helper and has to ask for what matters. Then the app is killed with an
// overlay open and has to come back as if nothing had happened, within the
// time budgets.json gives a start. Screenshots of each stage are written to
// the output folder.
//
// How the pieces fit:
//   - A debug build loads its frontend from http://localhost:1420. This script
//     serves the built frontend (`dist`) there, so the bundle that ships is
//     the one under test.
//   - On Windows the Tauri WebDriver (tauri-driver) is a thin proxy in front
//     of Microsoft Edge WebDriver. This script uses Edge WebDriver itself,
//     which saves compiling tauri-driver on every run. The test build has
//     the webview's debugging port open (see `--tauri-config` below); this
//     script starts the app and lets the driver attach to that port, so
//     the app's own output and exit are visible here when something fails.
//     The driver must match the installed WebView2 runtime, so the matching
//     one is downloaded when the runner's own differs.
//   - No test library: the protocol is a handful of HTTP calls.
//
// Usage: node scripts/e2e-smoke.mjs <app.exe> <dist folder> <output folder>
// macOS has no WebDriver for WKWebView, so its flows are covered by the
// command tests in src-tauri/src/ipc_tests.rs.
import { execFileSync, spawn } from "node:child_process";
import { generateKeyPairSync, randomBytes } from "node:crypto";
import {
  copyFileSync,
  createReadStream,
  existsSync,
  mkdirSync,
  readFileSync,
  realpathSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, normalize, resolve, sep } from "node:path";
import process from "node:process";
import { budgets } from "./check-budgets.mjs";
import { issueLicenseKey, publicKeyText } from "./license-keys.mjs";
import { connectAgent } from "./mcp-client.mjs";

const FRONTEND_PORT = 1420;
const DRIVER_PORT = 4445;
/** Where the app's webview offers the debugging protocol the driver attaches to. */
const DEBUG_PORT = 9515;
/** An update server that never answers: names under `.invalid` do not exist. */
const NO_SERVER = "https://updates.invalid/latest.json";

/**
 * A key for update packages in the form the updater takes, made for this
 * build and thrown away: without a key and a server the app offers no
 * updates, and nothing is ever signed with this one.
 */
function throwawayUpdateKey() {
  const spki = generateKeyPairSync("ed25519").publicKey.export({ type: "spki", format: "der" });
  const key = Buffer.concat([Buffer.from("Ed"), randomBytes(8), spki.subarray(-32)]);
  const file = `untrusted comment: end-to-end test\n${key.toString("base64")}\n`;
  return Buffer.from(file).toString("base64");
}

// `--tauri-config` prints what the app under test is built with (through the
// TAURI_CONFIG variable): the main window as configured, with the webview's
// debugging port open, and an update server that cannot be reached. The webview takes its arguments from the app, and the
// WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS variable is not applied on top of
// them, so the port has to be compiled into the test build. The release
// build never has it.
const config = JSON.parse(
  readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"),
);
if (process.argv[2] === "--tauri-config") {
  const [main, ...others] = config.app.windows;
  const args =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection " +
    `--remote-debugging-port=${DEBUG_PORT}`;
  console.log(
    JSON.stringify({
      app: { windows: [{ ...main, additionalBrowserArgs: args }, ...others] },
      plugins: { updater: { pubkey: throwawayUpdateKey(), endpoints: [NO_SERVER] } },
    }),
  );
  process.exit(0);
}

const [appPath, distDir, outDir] = process.argv.slice(2).map((value) => resolve(value));
if (!appPath || !distDir || !outDir) {
  console.error("usage: node scripts/e2e-smoke.mjs <app.exe> <dist folder> <output folder>");
  process.exit(2);
}

const DRIVER_URL = `http://127.0.0.1:${DRIVER_PORT}`;
const STEP_TIMEOUT_MS = 20_000;
/** What WebDriver calls the id of an element in its answers. */
const ELEMENT_KEY = "element-6066-11e4-a52e-4f735466cecf";

/**
 * The license this run uses, signed with a key pair made just now. A debug
 * build takes the public half from its environment; a release build does not.
 */
const seller = generateKeyPairSync("ed25519");
const licenseKey = issueLicenseKey({ privateKey: seller.privateKey }).key;

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

function log(message) {
  console.log(`[e2e] ${message}`);
}

// ---------------------------------------------------------------- frontend

const CONTENT_TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/x-icon",
  ".woff2": "font/woff2",
  ".json": "application/json",
};

function serveFrontend() {
  const server = createServer((request, response) => {
    let path;
    try {
      path = decodeURIComponent(new URL(request.url ?? "/", "http://localhost").pathname);
    } catch {
      response.writeHead(400).end();
      return;
    }
    const file = normalize(join(distDir, path === "/" ? "index.html" : path));
    if (!file.startsWith(distDir + sep) || !existsSync(file) || !statSync(file).isFile()) {
      response.writeHead(404).end();
      return;
    }
    response.writeHead(200, {
      "content-type": CONTENT_TYPES[extname(file)] ?? "application/octet-stream",
      "cache-control": "no-store",
      // A released app sends this itself; a debug build leaves it to its server.
      "content-security-policy": config.app.security.csp,
    });
    createReadStream(file).pipe(response);
  });
  return new Promise((done, failed) => {
    server.once("error", failed);
    // This machine only. The webview asks for "localhost", which Windows
    // answers with the IPv4 address when nothing listens on IPv6.
    server.listen(FRONTEND_PORT, "127.0.0.1", () => done(server));
  });
}

/**
 * What the machine knows about the app, for the log when it does not come up:
 * its processes, the windows it owns and the ports it listens on. Window
 * titles are left out on purpose.
 */
function describeApp(pid) {
  const windows =
    "Add-Type -Namespace E2E -Name Win -MemberDefinition '" +
    "public delegate bool P(System.IntPtr h, System.IntPtr l); " +
    '[DllImport("user32.dll")] public static extern bool EnumWindows(P p, System.IntPtr l); ' +
    '[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint p); ' +
    '[DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr h); ' +
    '[DllImport("user32.dll")] public static extern bool IsHungAppWindow(System.IntPtr h); ' +
    '[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(System.IntPtr h, System.Text.StringBuilder s, int n);' +
    "'; " +
    "$ids = @(Get-CimInstance Win32_Process | Where-Object { $_.Name -in 'universal-live-overlay.exe','msedgewebview2.exe' } | ForEach-Object { [uint32]$_.ProcessId }); " +
    "[E2E.Win]::EnumWindows({ param($h,$l) $p = 0; [void][E2E.Win]::GetWindowThreadProcessId($h, [ref]$p); " +
    "$s = New-Object System.Text.StringBuilder 256; [void][E2E.Win]::GetClassName($h, $s, 256); " +
    "$c = $s.ToString(); if (($ids -contains $p) -or $c -eq '#32770') { " +
    "Write-Output ('window pid=' + $p + ' class=' + $c + ' visible=' + [E2E.Win]::IsWindowVisible($h) + ' hung=' + [E2E.Win]::IsHungAppWindow($h)) }; $true }, [IntPtr]::Zero) | Out-Null";
  const parts = [
    [
      "processes",
      "Get-CimInstance Win32_Process | Where-Object { $_.Name -in 'universal-live-overlay.exe','msedgewebview2.exe' } | " +
        "ForEach-Object { 'pid=' + $_.ProcessId + ' parent=' + $_.ParentProcessId + ' threads=' + $_.ThreadCount + ' ' + $_.CommandLine }",
    ],
    ["windows", windows],
    [
      "listening ports",
      "$ids = @(Get-CimInstance Win32_Process | Where-Object { $_.Name -in 'universal-live-overlay.exe','msedgewebview2.exe' } | ForEach-Object { $_.ProcessId }); " +
        "Get-NetTCPConnection -State Listen | Where-Object { $ids -contains $_.OwningProcess } | " +
        "ForEach-Object { $_.LocalAddress + ':' + $_.LocalPort + ' pid=' + $_.OwningProcess }",
    ],
  ];
  for (const [name, command] of parts) {
    try {
      console.error(`[e2e] ${name} (app pid ${pid}):\n${powershell(command) || "(none)"}`);
    } catch (error) {
      console.error(`[e2e] ${name}: could not be read: ${error.message.split("\n")[0]}`);
    }
  }
}

// ----------------------------------------------------------------- network

const FIREWALL_RULES = "ULO end-to-end test";

/** Whether the program (a copy of curl) gets an answer from outside this machine. */
function reachesNetwork(program) {
  try {
    execFileSync(program, ["-sS", "-m", "10", "-o", "NUL", "https://github.com"], {
      stdio: "ignore",
    });
    return true;
  } catch {
    return false;
  }
}

/**
 * Cuts the app and its webview off from the network, so that the whole flow
 * proves that the app works without one. Only on a CI machine: this changes
 * the firewall. What the app does on this machine itself (the page server
 * and the debugging port) does not pass the firewall.
 *
 * Returns what puts everything back.
 */
function cutOffNetwork() {
  if (!process.env.CI) {
    log("not a CI machine: the network stays as it is");
    return () => {};
  }
  const off = powershell(
    "(Get-NetFirewallProfile | Where-Object { -not $_.Enabled }).Name -join ','",
  );
  const restore = () => {
    powershell(`Remove-NetFirewallRule -Group '${FIREWALL_RULES}' -ErrorAction SilentlyContinue`);
    if (off) powershell(`Set-NetFirewallProfile -Name ${off} -Enabled False`);
  };
  // Blocked like the app, to see that the rules do what they say.
  const probe = join(tmpdir(), "ulo-e2e-probe.exe");
  try {
    copyFileSync(join(process.env.SystemRoot ?? "C:\\Windows", "System32", "curl.exe"), probe);
    if (!reachesNetwork(probe)) throw new Error("The network check does not work here.");
    // The rules want the real path, and the temporary folder comes as a short one.
    const [app, blocked] = [appPath, probe].map((path) =>
      realpathSync.native(path).replaceAll("'", "''"),
    );
    powershell(
      "$ErrorActionPreference = 'Stop'; " +
        `$programs = @('${app}', '${blocked}') + @(Get-ChildItem 'C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application' ` +
        "-Recurse -Filter msedgewebview2.exe | ForEach-Object { $_.FullName }); " +
        "if ($programs.Count -lt 3) { throw 'the webview was not found' }; " +
        "foreach ($program in $programs) { New-NetFirewallRule -DisplayName $program " +
        `-Group '${FIREWALL_RULES}' -Direction Outbound -Action Block -Program $program | Out-Null }`,
    );
    if (off) powershell(`Set-NetFirewallProfile -Name ${off} -Enabled True`);
    if (reachesNetwork(probe)) throw new Error("The firewall rules do not block anything.");
  } catch (error) {
    restore();
    throw error;
  }
  log("the app and its webview are cut off from the network");
  return restore;
}

// ------------------------------------------------------------------ driver

function powershell(command) {
  return execFileSync("powershell", ["-NoProfile", "-NonInteractive", "-Command", command], {
    encoding: "utf8",
  }).trim();
}

function webviewVersion() {
  // The Evergreen WebView2 Runtime registers its version under this client id.
  const id = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
  const keys = [
    `HKLM:\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\${id}`,
    `HKLM:\\SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\${id}`,
    `HKCU:\\SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\${id}`,
  ];
  for (const key of keys) {
    try {
      const version = powershell(`(Get-ItemProperty -Path '${key}' -ErrorAction Stop).pv`);
      if (/^\d+(\.\d+){3}$/.test(version) && version !== "0.0.0.0") return version;
    } catch {
      // Not under this key.
    }
  }
  throw new Error("The WebView2 runtime is not installed, or its version could not be read.");
}

function driverVersion(driver) {
  const text = execFileSync(driver, ["--version"], { encoding: "utf8" });
  return /(\d+(?:\.\d+){3})/.exec(text)?.[1] ?? "";
}

/** Path of an Edge WebDriver whose major version is the WebView2 runtime's. */
async function matchingDriver() {
  const wanted = webviewVersion();
  const major = (version) => version.split(".")[0];
  const preinstalled = process.env.EDGEWEBDRIVER
    ? join(process.env.EDGEWEBDRIVER, "msedgedriver.exe")
    : "";
  if (preinstalled && existsSync(preinstalled)) {
    const have = driverVersion(preinstalled);
    log(`WebView2 runtime ${wanted}, preinstalled Edge WebDriver ${have}`);
    if (major(have) === major(wanted)) return preinstalled;
  }
  const folder = join(tmpdir(), `msedgedriver-${wanted}`);
  const driver = join(folder, "msedgedriver.exe");
  if (!existsSync(driver)) {
    log(`downloading Edge WebDriver ${wanted}`);
    const url = `https://msedgedriver.microsoft.com/${wanted}/edgedriver_win64.zip`;
    const response = await fetch(url);
    if (!response.ok)
      throw new Error(`Edge WebDriver ${wanted}: download answered ${response.status}.`);
    const zip = join(tmpdir(), `msedgedriver-${wanted}.zip`);
    writeFileSync(zip, Buffer.from(await response.arrayBuffer()));
    mkdirSync(folder, { recursive: true });
    // Windows ships a tar that reads zip files.
    execFileSync("tar", ["-xf", zip, "-C", folder]);
    if (!existsSync(driver))
      throw new Error("The downloaded Edge WebDriver archive has no driver in it.");
  }
  return driver;
}

async function startDriver() {
  const driver = spawn(await matchingDriver(), [`--port=${DRIVER_PORT}`], {
    stdio: ["ignore", "ignore", "inherit"],
  });
  driver.on("error", (error) => log(`Edge WebDriver could not be started: ${error.message}`));
  for (let attempt = 0; attempt < 50; attempt++) {
    try {
      const status = await fetch(`${DRIVER_URL}/status`);
      if (status.ok) return driver;
    } catch {
      // Not listening yet.
    }
    await sleep(200);
  }
  driver.kill();
  throw new Error("Edge WebDriver did not start.");
}

async function call(method, path, body) {
  const response = await fetch(`${DRIVER_URL}${path}`, {
    method,
    headers: { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const answer = await response.json();
  if (!response.ok) {
    const error = new Error(`${method} ${path}: ${answer.value?.error}: ${answer.value?.message}`);
    error.code = answer.value?.error;
    throw error;
  }
  return answer.value;
}

// ----------------------------------------------------------------- session

let session = "";

const inSession = (method, path, body) => call(method, `/session/${session}${path}`, body);

function script(source, ...args) {
  return inSession("POST", "/execute/sync", { script: source, args });
}

/** Text of the whole window, for the log when a step fails. */
function pageText() {
  return script("return document.body.innerText").catch(() => "(the page could not be read)");
}

async function waitFor(description, check) {
  const deadline = Date.now() + STEP_TIMEOUT_MS;
  let lastError;
  while (Date.now() < deadline) {
    try {
      const value = await check();
      if (value) return value;
    } catch (error) {
      lastError = error;
    }
    await sleep(150);
  }
  throw new Error(
    `Timed out waiting for: ${description}${lastError ? ` (${lastError.message})` : ""}`,
  );
}

/** The first visible element matching an XPath, waiting for it to appear. */
function find(xpath) {
  return waitFor(`element ${xpath}`, async () => {
    const elements = await inSession("POST", "/elements", { using: "xpath", value: xpath });
    for (const element of elements) {
      const id = element[ELEMENT_KEY];
      if (await inSession("GET", `/element/${id}/displayed`)) return id;
    }
    return undefined;
  });
}

async function type(xpath, value) {
  await inSession("POST", `/element/${await find(xpath)}/value`, { text: value });
}

async function click(xpath) {
  const id = await find(xpath);
  // The element can be replaced between finding and clicking: find it again then.
  try {
    await inSession("POST", `/element/${id}/click`, {});
  } catch (error) {
    if (error.code !== "stale element reference") throw error;
    await inSession("POST", `/element/${await find(xpath)}/click`, {});
  }
}

const text = (value) => `normalize-space()=${JSON.stringify(value)}`;
const button = (name) => `//button[${text(name)}]`;
const heading = (name) => `//main//h1[${text(name)}]`;
const navLink = (name) => `//nav//a[${text(name)}]`;

async function windowShot(name) {
  const png = await inSession("GET", "/screenshot");
  writeFileSync(join(outDir, `${name}.png`), Buffer.from(png, "base64"));
}

/** The whole desktop, which is the only picture that shows the native overlays. */
function desktopShot(name) {
  const file = join(outDir, `${name}.png`).replaceAll("'", "''");
  try {
    powershell(
      "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; " +
        "$b=[System.Windows.Forms.SystemInformation]::VirtualScreen; " +
        "$i=New-Object System.Drawing.Bitmap $b.Width,$b.Height; " +
        "$g=[System.Drawing.Graphics]::FromImage($i); " +
        "$g.CopyFromScreen($b.Left,$b.Top,0,0,$i.Size); " +
        `$i.Save('${file}'); $g.Dispose(); $i.Dispose()`,
    );
  } catch (error) {
    // A picture for people; the checks do not depend on it.
    log(`desktop screenshot "${name}" failed: ${error.message.split("\n")[0]}`);
  }
}

// -------------------------------------------------------------------- flow

async function run() {
  log("the first start opens the introduction, step by step");
  await find(heading("Welcome to Universal Live Overlay"));
  await windowShot("0-introduction");
  await click(button("Continue"));
  await find(heading("There is always a way back"));
  await click(button("Continue"));
  await find(heading("Two choices before you start"));
  await click(button("Look around first"));

  log("after it the app is on Home and has talked to the native side");
  await find(heading("Home"));
  await find("//p[starts-with(normalize-space(), 'Version ')]");
  await find(`//*[${text("No overlays yet")}]`);
  await windowShot("1-home");

  log("the free version says that a whole monitor is part of Pro");
  const wholeMonitor = `//*[@role='radiogroup' and @aria-label='What to capture']//*[${text("Monitor")}]`;
  await click(navLink("New capture"));
  await find(heading("New capture"));
  await click(wholeMonitor);
  await find("//*[@role='status'][contains(., 'whole monitor is part of Pro')]");

  log("a license key unlocks Pro, checked by the native side");
  await click("//a[starts-with(normalize-space(), 'License')]");
  await find(heading("License"));
  await type("//main//textarea", licenseKey);
  await click(button("Unlock Pro"));
  await find("//main//header//p[starts-with(normalize-space(), 'You have Pro')]");
  await windowShot("1-license");

  log("the capture screen lists the real monitors");
  await click(navLink("New capture"));
  await find(heading("New capture"));
  await click(wholeMonitor);
  const monitors = "//*[@role='radiogroup'][not(@aria-label)]//button[@role='radio']";
  await click(`(${monitors})[1]`);

  log("the live preview is a native overlay over the preview box");
  await find(
    "//*[@data-testid='capture-preview']//*[starts-with(normalize-space(), 'Live preview of')]",
  );
  // Long enough for the first frames to arrive, so the picture shows them.
  await sleep(1500);
  await windowShot("2-capture-window");
  desktopShot("2-capture-desktop");

  log("an overlay is created and shown in the manager as live");
  await click(button("Create overlay"));
  await find(heading("Overlays"));
  const tab = "//*[@role='tablist']//button[@role='tab']";
  await find(`${tab}[.//*[${text("Live")}]]`);
  const tabCount = (await inSession("POST", "/elements", { using: "xpath", value: tab })).length;
  if (tabCount !== 1) {
    throw new Error(`Expected one overlay after leaving the capture screen, found ${tabCount}.`);
  }
  await sleep(1500);
  await windowShot("3-overlays-window");
  desktopShot("3-overlays-desktop");

  log("the overlay freezes and resumes");
  await click(button("Freeze"));
  await find(`${tab}[.//*[${text("Frozen")}]]`);
  await click(button("Resume"));
  await find(`${tab}[.//*[${text("Live")}]]`);

  log("the overlay hides and shows");
  await click(button("Hide"));
  await find(`${tab}[.//*[${text("Hidden")}]]`);
  await click(button("Show"));
  await find(`${tab}[.//*[${text("Live")}]]`);

  const removeOverlay = async () => {
    await click(button("Remove"));
    await click(`//*[@role='dialog']${button("Remove")}`);
    await find(`//*[${text("No overlays yet")}]`);
  };

  log("the overlay is saved in a layout, and removed after confirmation");
  await click(navLink("Saved layouts"));
  await find(heading("Saved layouts"));
  await click(button("Save current layout"));
  const name = await find("//*[@role='dialog']//input");
  await inSession("POST", `/element/${name}/value`, { text: "E2E layout" });
  await click(`//*[@role='dialog']${button("Save")}`);
  const layout = "//ul[@aria-label='Saved layouts']/li";
  await find(`${layout}//*[${text("E2E layout")}]`);
  await click(navLink("Overlays"));
  await removeOverlay();

  log("restoring the layout finds the monitor again and brings the overlay back live");
  await click(navLink("Saved layouts"));
  await click(`${layout}//button[@aria-label='Restore E2E layout']`);
  await find("//*[starts-with(normalize-space(), 'Restored \"E2E layout\"')]");
  await windowShot("4-layouts");
  await click(navLink("Overlays"));
  await find(`${tab}[.//*[${text("Live")}]]`);
  await removeOverlay();
  await click(navLink("Saved layouts"));
  await click(`${layout}//button[@aria-label='Delete E2E layout']`);
  await click(`//*[@role='dialog']${button("Delete")}`);
  await find(`//*[${text("No saved layouts")}]`);

  log("a setting is saved by the native side and survives a reload");
  await click(navLink("Settings"));
  await find(heading("Settings"));
  const startup =
    "//button[@role='switch'][@aria-labelledby=//*[normalize-space()='Restore the last layout']/@id]";
  const checked = async () =>
    (await inSession("GET", `/element/${await find(startup)}/attribute/aria-checked`)) === "true";
  const before = await checked();
  await click(startup);
  await waitFor("the switch to change", async () => (await checked()) !== before);
  await nothingWasBlocked();
  await inSession("POST", "/refresh", {});
  await find(heading("Settings"));
  await waitFor("the saved value after a reload", async () => (await checked()) !== before);
  // Put it back, so a second run on the same machine starts the same way.
  await click(startup);
  await waitFor("the switch to change back", async () => (await checked()) === before);

  log("without a network the update check says so, and nothing else is in the way");
  const updates = "//section[.//h2[normalize-space()='Updates']]";
  // The app may be looking by itself at this moment.
  await waitFor("the update check to be free", async () =>
    inSession("GET", `/element/${await find(`${updates}${button("Check now")}`)}/enabled`),
  );
  await click(`${updates}${button("Check now")}`);
  await find(`${updates}//*[@role='alert'][contains(., 'could not be reached')]`);
  await windowShot("5-settings");
  await nothingWasBlocked();

  log("the licenses open in the system's text viewer");
  await click(button("Show licenses"));
  const viewer = "$_.CommandLine -like '*THIRD_PARTY_NOTICES*' -and $_.ProcessId -ne $PID";
  const viewers = () =>
    powershell(
      `Get-CimInstance Win32_Process | Where-Object { ${viewer} } | ForEach-Object { $_.ProcessId }`,
    );
  await waitFor("the text viewer", viewers);
  desktopShot("5-licenses-desktop");
  powershell(`Stop-Process -Force -Id ${viewers().split(/\s+/).join(",")} -ErrorAction Ignore`);
}

/** An AI agent lets itself in with its key, works, and asks where it has to. */
/** Does `action` to the app's window, `$h`, and tells how it is on the screen. */
function mainWindow(action = "") {
  const answer = powershell(
    "Add-Type -Namespace E2E -Name Main -MemberDefinition '" +
      '[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern System.IntPtr FindWindow(string c, string t); ' +
      '[DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr h, int how); ' +
      '[DllImport("user32.dll")] public static extern bool IsIconic(System.IntPtr h); ' +
      '[DllImport("user32.dll")] public static extern bool IsZoomed(System.IntPtr h); ' +
      '[DllImport("user32.dll")] public static extern int GetWindowLong(System.IntPtr h, int i); ' +
      '[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();' +
      "'; " +
      `$h = [E2E.Main]::FindWindow([NullString]::Value, '${config.app.windows[0].title}'); ` +
      "if ($h -eq [IntPtr]::Zero) { throw 'no window' }; " +
      `${action}; ` +
      "@{ minimized = [E2E.Main]::IsIconic($h); maximized = [E2E.Main]::IsZoomed($h); " +
      "topmost = ([E2E.Main]::GetWindowLong($h, -20) -band 8) -ne 0; " +
      "active = [E2E.Main]::GetForegroundWindow() -eq $h } | ConvertTo-Json -Compress",
  );
  return JSON.parse(answer);
}

async function agentAtWork() {
  log("AI agents are switched on, and one gets a key");
  await click(navLink("AI agents"));
  await find(heading("AI agents"));
  const control =
    "//button[@role='switch'][@aria-labelledby=//*[normalize-space()='Let AI agents control the app']/@id]";
  await click(control);
  await find(`${control.slice(0, -1)} and @aria-checked='true']`);
  await click(button("Add an agent"));
  await type("//*[@role='dialog']//input", "Test agent");
  await click(`//*[@role='dialog']${button("Add")}`);
  await click(`//*[@role='dialog']//button[@role='radio'][${text("Other agents")}]`);
  const steps = await find("//*[@role='dialog']//pre[starts-with(normalize-space(), '{')]");
  const setup = JSON.parse(await inSession("GET", `/element/${steps}/text`)).mcpServers[
    "universal-live-overlay"
  ];
  await click(button("Done"));

  log("it starts the helper as the steps say, and opens an overlay without asking");
  const agent = await connectAgent(setup);
  const { tools } = await agent.request("tools/list", {});
  if (!tools.some(({ name }) => name === "create_overlay"))
    throw new Error("No tools were listed.");
  const works = async (tool, args) => {
    const { ok, text: answer } = await agent.callTool(tool, args);
    if (!ok) throw new Error(`${tool} did not work: ${answer}`);
    return JSON.parse(answer);
  };
  const { monitors, windows } = await works("list_sources");
  if (windows.some((window) => "title" in window)) throw new Error("Titles were given unasked.");
  // In the middle of the screen, where the question has to be above it.
  const { x, y, width, height } = monitors[0].bounds;
  const frame = {
    x: Math.round(x + width / 2 - 200),
    y: Math.round(y + height / 2 - 150),
    width: 400,
    height: 300,
  };
  const { overlay } = await works("create_overlay", {
    source: { kind: "monitor", id: monitors[0].id },
    crop: { x: 0, y: 0, width: 400, height: 300 },
    frame,
    name: "Agent overlay",
  });
  await find("//ul[@aria-label='What agents did']/li[contains(., 'Agent overlay')]");

  log("it has to ask for the titles of windows, and the user says no");
  const question = "//*[@role='alertdialog']";
  const titles = agent.callTool("list_sources", { include_titles: true });
  await find(`${question}[contains(., 'Test agent wants to read window titles')]`);
  await windowShot("6-agent-question");
  await click(`${question}${button("Don't allow")}`);
  const refused = await titles;
  if (refused.ok) throw new Error(`Titles were given against the user's will: ${refused.text}`);

  log(
    "it has to ask to let clicks through, and the user says yes, with the window minimized before",
  );
  // Maximized before that, to see that this is not forgotten.
  mainWindow("[void][E2E.Main]::ShowWindow($h, 3); [void][E2E.Main]::ShowWindow($h, 6)");
  await waitFor("the window to be minimized", () => mainWindow().minimized);
  const change = works("update_overlay", { overlay_id: overlay.id, click_through: true });
  // A failure is reported where it is awaited, which can be after the next steps.
  change.catch(() => {});
  await find(`${question}[contains(., 'Agent overlay')]`);
  await sleep(1500);
  desktopShot("6-agent-question-desktop");
  const shown = mainWindow();
  if (shown.minimized || !shown.topmost || shown.active)
    throw new Error(`The question is not above everything, or took over: ${JSON.stringify(shown)}`);
  await click(`${question}${button("Allow")}[not(@disabled)]`);
  if (!(await change).overlay.click_through) throw new Error("The change was not made.");
  await waitFor("the window to go back", () => {
    const { minimized, topmost } = mainWindow();
    return minimized && !topmost;
  });
  mainWindow("[void][E2E.Main]::ShowWindow($h, 9)");
  await waitFor("the window to be maximized again", () => mainWindow().maximized);
  mainWindow("[void][E2E.Main]::ShowWindow($h, 9)");
  await waitFor("the window to have its size again", () => !mainWindow().maximized);
  await windowShot("6-agent-activity");

  log("it closes its overlay and leaves, and once agents are switched off it cannot come back");
  await works("close_overlay", { overlay_id: overlay.id });
  const code = await agent.close();
  if (code !== 0) throw new Error(`The helper ended with code ${code}.`);
  await click(control);
  await find(`${control.slice(0, -1)} and @aria-checked='false']`);
  const late = await connectAgent(setup);
  const answer = await late.callTool("get_status");
  await late.close();
  if (answer.ok) throw new Error("An agent got in although agents are switched off.");
  await click("//button[@aria-label='Remove Test agent']");
  await click(`//*[@role='dialog']${button("Remove")}`);
  await find(`//*[${text("No agents yet")}]`);
  await nothingWasBlocked();
}

/** The interface needs nothing that its content security policy refuses. */
async function nothingWasBlocked() {
  const blocked = await script(`
    const reports = [];
    const observer = new ReportingObserver((found) => reports.push(...found), {
      types: ["csp-violation"],
      buffered: true,
    });
    observer.observe();
    reports.push(...observer.takeRecords());
    observer.disconnect();
    return reports.map(({ body }) => body.effectiveDirective + " " + body.blockedURL);
  `);
  if (blocked.length > 0) {
    throw new Error(`The content security policy blocked: ${blocked.join(", ")}`);
  }
}

/** The app's processes that run now, its webview's included. */
function appProcesses() {
  const list = powershell(
    "Get-CimInstance Win32_Process | Where-Object { $_.Name -eq 'universal-live-overlay.exe' -or " +
      `($_.Name -eq 'msedgewebview2.exe' -and $_.CommandLine -like '*${config.identifier}*') } | ` +
      "ForEach-Object { $_.Name }",
  );
  return list.split(/\s+/).filter(Boolean);
}

/** Ends the app the hard way, as the task manager or a crash does. */
async function kill(app) {
  app.kill("SIGKILL");
  await inSession("DELETE", "").catch(() => {});
  session = "";
  await waitFor("every process of the app to be gone", () => appProcesses().length === 0);
}

/** `restart` starts the app again and returns once its window can be driven. */
async function crashAndComeBack(app, restart) {
  const tab = "//*[@role='tablist']//button[@role='tab']";
  const live = `${tab}[.//*[${text("Live")}]]`;

  log("an overlay is open and saved in a layout that is to open with the app");
  await click(navLink("New capture"));
  await click(`//*[@role='radiogroup' and @aria-label='What to capture']//*[${text("Monitor")}]`);
  await click("(//*[@role='radiogroup'][not(@aria-label)]//button[@role='radio'])[1]");
  await click(button("Create overlay"));
  await find(live);
  await click(navLink("Saved layouts"));
  await click(button("Save current layout"));
  await type("//*[@role='dialog']//input", "Crash layout");
  await click(`//*[@role='dialog']${button("Save")}`);
  await find(`//ul[@aria-label='Saved layouts']/li//*[${text("Crash layout")}]`);
  await click(navLink("Settings"));
  const startup =
    "//button[@role='switch'][@aria-labelledby=//*[normalize-space()='Restore the last layout']/@id]";
  await click(startup);
  await find(`${startup.slice(0, -1)} and @aria-checked='true']`);

  log("the app is killed and starts again: layout and overlay are back");
  await kill(app);
  desktopShot("6-killed-desktop");
  const started = Date.now();
  app = await restart();
  await find(heading("Home"));
  const seconds = (Date.now() - started) / 1000;
  log(`the start took ${seconds.toFixed(1)} s, of ${budgets.startSeconds} s at most`);
  if (seconds > budgets.startSeconds) throw new Error("The start of the app took too long.");
  await click(navLink("Overlays"));
  await find(live);

  log("killed while it opens the layout, the app leaves it closed the next time and says so");
  await kill(app);
  app = await restart();
  await find("//*[starts-with(normalize-space(), 'Your last layout was left closed')]");
  await windowShot("7-left-closed");
  await click(navLink("Overlays"));
  await find(`//*[${text("No overlays yet")}]`);
  await click("//a[starts-with(normalize-space(), 'License')]");
  await find("//main//header//p[starts-with(normalize-space(), 'You have Pro')]");
}

/** Starts the app with its webview open to the driver and waits until the webview is there. */
async function startApp() {
  const app = spawn(appPath, [], {
    stdio: ["ignore", "inherit", "inherit"],
    env: {
      ...process.env,
      RUST_BACKTRACE: "1",
      ULO_LICENSE_PUBLIC_KEY: publicKeyText(seller.publicKey),
      // Long enough for a slow machine to be killed in time.
      ULO_LAYOUT_SETTLE_SECONDS: "300",
    },
  });
  let ended = "";
  app.on("error", (error) => {
    ended = `could not be started: ${error.message}`;
  });
  app.on("exit", (code, signal) => {
    ended = `ended by itself (exit code ${code}, signal ${signal})`;
  });
  for (let attempt = 0; attempt < 300; attempt++) {
    if (ended) break;
    try {
      const answer = await fetch(`http://127.0.0.1:${DEBUG_PORT}/json/version`);
      if (answer.ok) {
        log(`the app's webview is up: ${(await answer.json()).Browser}`);
        return app;
      }
    } catch {
      // Not listening yet.
    }
    await sleep(200);
  }
  if (!ended) describeApp(app.pid);
  desktopShot("failure-desktop");
  app.kill();
  throw new Error(`The app ${ended || "did not open its webview within a minute"}.`);
}

/** Lets the driver attach to the webview of the running app. */
async function connect() {
  const created = await call("POST", "/session", {
    capabilities: {
      alwaysMatch: {
        browserName: "webview2",
        "ms:edgeOptions": { debuggerAddress: `127.0.0.1:${DEBUG_PORT}` },
      },
    },
  });
  session = created.sessionId;
  await inSession("POST", "/timeouts", { script: 10_000, pageLoad: 30_000, implicit: 0 });
}

async function main() {
  if (process.platform !== "win32") {
    throw new Error("This test drives WebView2 and only runs on Windows.");
  }
  mkdirSync(outDir, { recursive: true });
  const server = await serveFrontend();
  let driver;
  let app;
  const start = async () => {
    app = await startApp();
    await connect();
    return app;
  };
  let failed = false;
  let reconnect;
  try {
    driver = await startDriver();
    reconnect = cutOffNetwork();
    await start();
    await run();
    await agentAtWork();
    await crashAndComeBack(app, start);
    log("passed");
  } catch (error) {
    failed = true;
    console.error(`[e2e] FAILED: ${error.message}`);
    if (session) {
      console.error(`[e2e] the window showed:\n${await pageText()}`);
      await windowShot("failure-window").catch(() => {});
    }
    if (app) desktopShot("failure-desktop");
  } finally {
    if (session) await inSession("DELETE", "").catch(() => {});
    app?.kill();
    driver?.kill();
    server.close();
    reconnect?.();
  }
  process.exit(failed ? 1 : 0);
}

await main();
