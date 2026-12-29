#!/usr/bin/env bash
# Checks the macOS disk image on a CI machine: what is in it, that the app is
# built for the right systems, and that it starts, answers a second start,
# quits when asked and can be put in place of an older copy. macOS has no
# WebDriver for its webview, so what the window shows is kept as screenshots.
#
#   scripts/verify-installer.sh <image.dmg> <output folder>
#
# Only for CI: it installs and removes the app and its data.
set -euo pipefail

image=$1
output=$2
[ -n "${CI:-}" ] || { echo "Only for CI: this installs and removes the app and its data." >&2; exit 1; }

here=$(cd "$(dirname "$0")" && pwd)
config="$here/../src-tauri/tauri.conf.json"
name=$(jq -r .productName "$config")
identifier=$(jq -r .identifier "$config")
oldest=$(jq -r .bundle.macOS.minimumSystemVersion "$config")
app="/Applications/$name.app"
binary="$app/Contents/MacOS/universal-live-overlay"
log="$HOME/Library/Logs/$identifier/app.log"
data="$HOME/Library/Application Support/$identifier"
mount=$(mktemp -d)
mkdir -p "$output"

step() { echo "[installer] $1"; }
ok() { echo "  ok  $1"; }
fail() { echo "Not true: $1" >&2; exit 1; }
processes() { pgrep -f "^$binary" || true; }

# wait_for <seconds> <what> <command...>
wait_for() {
  local seconds=$1 what=$2
  shift 2
  for ((i = 0; i < seconds * 2; i++)); do
    if "$@"; then ok "$what"; return; fi
    sleep 0.5
  done
  fail "$what (within $seconds seconds)"
}

starts() { grep -c 'started' "$log" 2> /dev/null || true; }
started_since() { [ "$(starts)" != "$1" ] && runs; }
runs() { [ -n "$(processes)" ]; }
is_gone() { [ -z "$(processes)" ]; }
is_alone() { [ "$(processes)" = "$1" ]; }
shows_window() {
  [ "$(osascript -e "tell application \"System Events\" to count windows of (first process whose bundle identifier is \"$identifier\")" 2> /dev/null)" = 1 ]
}

finish() {
  local code=$?
  if [ "$code" -ne 0 ]; then
    screencapture -x "$output/failure.png" || true
    echo "Processes: $(processes)"
    tail -40 "$log" 2> /dev/null || true
    ls ~/Library/Logs/DiagnosticReports 2> /dev/null || true
  fi
  hdiutil detach "$mount" -quiet 2> /dev/null || true
}
trap finish EXIT

step "the disk image"
echo "  $(du -h "$image" | cut -f1) image"
hdiutil attach "$image" -nobrowse -readonly -quiet -mountpoint "$mount"
[ -d "$mount/$name.app" ] || fail "the image holds the app"
[ "$(readlink "$mount/Applications")" = /Applications ] || fail "the image has a link to Applications"
ok "the app is there, with a link to Applications"
ditto "$mount/$name.app" "$app"

step "the app"
info() { plutil -extract "$1" raw "$app/Contents/Info.plist"; }
[ "$(lipo -archs "$binary")" = arm64 ] || fail "the app is built for Apple Silicon"
[ "$(info CFBundleIdentifier)" = "$identifier" ] || fail "the identifier is the configured one"
[ "$(info LSMinimumSystemVersion)" = "$oldest" ] || fail "macOS $oldest is the oldest system"
echo "  version $(info CFBundleShortVersionString), $(du -sh "$app" | cut -f1) app"
ok "Apple Silicon, from macOS $oldest"
# Without any seal macOS calls a downloaded app damaged and offers no way on.
codesign --verify --deep --strict "$app" || fail "the app is sealed"
ok "the app is sealed"
others=$(otool -L "$binary" | tail -n +2 | awk '{print $1}' | grep -v -e '^/System/Library/' -e '^/usr/lib/' || true)
[ -z "$others" ] || fail "the app needs only what macOS has, and not $others"
ok "it needs only libraries that macOS has"
[ -s "$app/Contents/Resources/THIRD_PARTY_NOTICES.txt" ] || fail "the licenses of the libraries are there"
ok "the licenses of the libraries are there"

step "the helper of an AI agent"
hello='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}'
answer=$({ echo "$hello"; sleep 3; } | "$binary" mcp) || fail "the helper ends without a problem"
[[ "$answer" == *'"serverInfo"'* ]] || fail "the helper introduces itself, and not: $answer"
ok "it answers, and ends with the agent"

step "first start"
before=$(starts)
open "$app"
wait_for 60 "the app has started" started_since "$before"
wait_for 30 "it shows its window" shows_window
sleep 5
screencapture -x "$output/1-first-start.png"
first=$(processes)

step "a second start does not run a second app"
open -n "$app"
sleep 3
wait_for 15 "there is one app, the first one" is_alone "$first"

step "quit"
osascript -e "tell application id \"$identifier\" to quit"
wait_for 20 "the app has ended" is_gone
[ -f "$data/app.db" ] || fail "the settings are kept"
ok "the settings are kept"

step "put a new copy in place of the old one"
rm -rf "$app"
ditto "$mount/$name.app" "$app"
before=$(starts)
open "$app"
wait_for 60 "the new copy has started" started_since "$before"
sleep 3
screencapture -x "$output/2-new-copy.png"
osascript -e "tell application id \"$identifier\" to quit"
wait_for 20 "the app has ended" is_gone

step "remove"
rm -rf "$app" "$data" "$HOME/Library/Logs/$identifier" "$HOME/Library/WebKit/$identifier" "$HOME/Library/Caches/$identifier"
step "done"
