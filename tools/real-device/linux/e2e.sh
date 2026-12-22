#!/usr/bin/env bash

# SPDX-FileCopyrightText: Distronode Corporation
#
# SPDX-License-Identifier: Apache-2.0

# The desktop end-to-end checks: the real app, on the harness's private display, bus and
# keyring, driven through its tray menu, its windows and its global shortcut, with every
# outcome checked and printed as PASS or FAIL. What harness.sh leaves to a person (look
# at the tray, press the keys, measure the window), this does and asserts.
#
#   e2e.sh <app-binary> <run-dir>
#
# <app-binary> is a build with its frontend embedded (`npm run tauri build -- --debug
# --no-bundle` makes target/debug/bridgewatch-app). <run-dir> is a new, empty directory;
# it keeps the logs and the captures, and also the throwaway keyring and its password,
# so delete it when done. Exits 0 only when every check passed.
#
# An instrumented build (cargo llvm-cov show-env) with LLVM_PROFILE_FILE set writes its
# coverage profile there when the app quits, which the last check makes it do through
# its own Quit item: harness.sh lets that one variable through.
set -euo pipefail

H="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HS="$H/harness.sh"
APP="$(realpath "${1:?usage: e2e.sh <app-binary> <run-dir>}")"
RUN="${2:?usage: e2e.sh <app-binary> <run-dir>}"
[ -x "$APP" ] || { echo "e2e: $APP is not an executable" >&2; exit 64; }
# The shortcut the config sets, and the one a reload swaps in: as [ui].hotkey spells them,
# and as xt.py presses them. Nothing else on the private display holds either.
HOTKEY1="Ctrl+Alt+B" KEY1="ctrl+alt+b"
HOTKEY2="Ctrl+Alt+N" KEY2="ctrl+alt+n"

fails=0
pass() { echo "PASS  $1"; }
fail() { echo "FAIL  $1${2:+: $2}"; fails=$((fails + 1)); }
# check <name> <cmd...>: PASS when the command succeeds.
check() { local n="$1"; shift; if "$@"; then pass "$n"; else fail "$n"; fi; }
# until <seconds> <cmd...>: retry the command every 0.2 s until it succeeds or time runs out.
until_ok() {
  local end=$((SECONDS + $1)); shift
  until "$@" >/dev/null 2>&1; do [ "$SECONDS" -lt "$end" ] || return 1; sleep 0.2; done
}

# The run directory is taken as given, never by evaluating what `start` prints, so a path
# with spaces or shell syntax in it is only ever a path.
"$HS" start "$RUN" >/dev/null || exit 1
BWH_RUN="$(cd "$RUN" && pwd)"
export BWH_RUN
app_pid=""
finish() {
  [ -n "$app_pid" ] && kill "$app_pid" 2>/dev/null || true
  "$HS" stop >/dev/null 2>&1 || true
}
trap finish EXIT

# The capture guard first: the display is this session's own Xvfb, before anything runs
# on it.
"$HS" guard || { echo "e2e: the private display failed its check" >&2; exit 1; }
# Captures are evidence for a person and need ffmpeg; no check depends on them.
shot() { if command -v ffmpeg >/dev/null; then "$HS" shot "$@" >/dev/null || true; fi; }

xt() { "$HS" run python3 -I "$H/xt.py" "$@"; }
tray() { "$HS" run python3 -I "$H/tray.py" "$@"; }
layout() { tray layout 2>/dev/null; }
# The popover's window, by its exact title (Settings' title starts with the same word).
popover_shown() { [ -n "$(xt named bridgewatch)" ]; }
popover_hidden() { [ -z "$(xt named bridgewatch)" ]; }
settings_shown() { [ -n "$(xt named 'bridgewatch — Settings')" ]; }
wizard_shown() { [ -n "$(xt named 'bridgewatch — Setup')" ]; }
app_log_has() { grep -qF -- "$1" "$BWH_RUN/log/app.log"; }
registered_twice() { [ "$(grep -cF 'global shortcut registered' "$BWH_RUN/log/app.log")" -ge 2 ]; }
standin_asked() { "$HS" reqs a | grep -q token-a; }
menu_has() { layout | grep -qF -- "$1"; }
GLYPHS="$H/../../../src-tauri/icons/tray/color"
# The tray item shows the same pixels as that glyph.
icon_is() { tray icon-is "$GLYPHS/$1.png"; }
# What the app asked the desktop to open. The harness puts a recording xdg-open first on
# the app's PATH, so nothing opens.
asked_to_open() { grep -qF -- "$1" "$BWH_RUN/log/xdg-open.log"; }
# notified <text>: the id of the notification whose title has it, as the server recorded it.
notified() {
  python3 -I - "$BWH_RUN/log/notifications.jsonl" "$1" <<'PY'
import json, sys
found = [r["id"] for r in map(json.loads, open(sys.argv[1], encoding="utf-8"))
         if r["event"] == "notify" and sys.argv[2] in r["summary"]]
if not found:
    sys.exit(1)
print(found[-1])
PY
}

# A stand-in GitLab project whose pipeline failed, a made-up own token in the throwaway
# keyring, and a config with the global shortcut set. hide_on_blur is off because a bare
# X server has no window manager to give the focus back; send_crash_reports is answered so
# the app does not ask; commit_titles is off so the stand-in sees only pipeline requests.
#
# write_state <status of test:unit> [pipeline id]: the stand-in re-reads this on every
# request.
write_state() {
  cat >"$BWH_RUN/srv/a.state.json.part" <<EOF
{"token_expires_at": null,
 "projects": {"101": {"path": "acme/web", "pipeline": ${2:-9101},
   "sha": "0123456789abcdef0123456789abcdef01234567",
   "jobs": [["build", "build", "success"], ["test", "test:unit", "$1"]]}}}
EOF
  mv "$BWH_RUN/srv/a.state.json.part" "$BWH_RUN/srv/a.state.json"
}
write_state failed
port="$("$HS" standin a)"
"$HS" run secret-tool store --label=bridgewatch service bridgewatch:standin username token <"$("$HS" token a)"
cfg="$BWH_RUN/home/.config/bridgewatch/config.toml"
mkdir -p "$(dirname "$cfg")"
write_config() {
  cat >"$cfg.part" <<EOF
[icon]
mode = "color"

[ui]
hotkey = "$1"
send_crash_reports = false
commit_titles = false

[ui.popover]
hide_on_blur = false

[accounts.standin]
provider = "gitlab"
base_url = "http://127.0.0.1:$port"
token = { own = true }

[[watches]]
id = "web"
account = "standin"
project = 101
ref = "main"
EOF
  mv "$cfg.part" "$cfg"
}
write_config "$HOTKEY1"

# Launched here rather than through `harness.sh launch`, so its exit status can be read.
"$HS" run "$APP" >"$BWH_RUN/log/app.log" 2>&1 &
app_pid=$!
echo "$app_pid" >>"$BWH_RUN/pids"
echo "app: pid $app_pid, log $BWH_RUN/log/app.log"

# 1. The run loop: the app starts, builds its tray and registers it with the host.
check "the app registers a tray item" until_ok 60 grep -q register "$BWH_RUN/log/sni.jsonl"
check "the app is still running once its tray is up" kill -0 "$app_pid"

# 2. The tray menu, as a tray host reads it over dbusmenu.
for label in "Show status" "Refresh now" "Pause notifications" "Settings…" "Quit bridgewatch"; do
  check "the tray menu has \"$label\"" until_ok 10 menu_has "'$label'"
done
check "\"Launch at login\" is unchecked" until_ok 5 menu_has "toggle=checkmark:0"

# 3. The poll loop: the stand-in is asked with the made-up token, and the tray shows the
# failed pipeline's glyph. Then the pipeline passes, "Refresh now" polls at once, and the
# glyph follows.
check "the poll loop asks the stand-in with the made-up token" until_ok 30 standin_asked
check "the tray shows the failed glyph" until_ok 30 icon_is failed
check "the failure that was there at launch is not notified" test ! -s "$BWH_RUN/log/notifications.jsonl"
write_state success
tray click "Refresh now" >/dev/null
check "after \"Refresh now\" the tray shows the passed glyph" until_ok 30 icon_is succeeded_no_deploy
check "the pass is notified as fixed again" until_ok 30 notified "fixed again"
# A new pipeline fails: that is news too, and a click on the notification opens the failed job.
write_state failed 9102
tray click "Refresh now" >/dev/null
check "a new failed pipeline is notified" until_ok 30 notified ": failed"
if id="$(notified ": failed")"; then
  "$HS" click-notification "$id" >/dev/null
  check "a click on it opens the failed job's page" until_ok 10 asked_to_open "/acme/web/-/jobs/910201"
fi

# 4. The global shortcut: registered from [ui].hotkey, and each press toggles the popover.
check "the global shortcut is registered" until_ok 10 app_log_has "global shortcut registered"
check "the popover starts hidden" popover_hidden
xt key "$KEY1"
check "the shortcut shows the popover" until_ok 10 popover_shown
xt key "$KEY1"
check "the shortcut again hides it" until_ok 10 popover_hidden

# 5. The tray's "Show status" opens the popover window: mapped, on screen, the configured
# width, and its webview drew something.
tray click "Show status" >/dev/null
check "\"Show status\" shows the popover" until_ok 10 popover_shown
if popover_shown; then
  read -r px py pw ph < <(xt geom "$(xt named bridgewatch | head -1)")
  echo "      popover at ${px},${py}, ${pw}x${ph}"
  check "the popover is the configured 440 px wide" test "$pw" -eq 440
  IFS=x read -r sw sh < <(sed -n 's/^BWH_SCREEN=//p' "$BWH_RUN/session.env")
  check "the popover is on screen" test "$px" -ge 0 -a "$py" -ge 0 \
    -a $((px + pw)) -le "$sw" -a $((py + ph)) -le "$sh"
  # An empty or failed webview is one flat colour; rendered text and icons are many.
  popover_drawn() { [ "$(xt colours "$(xt named bridgewatch | head -1)")" -ge 16 ]; }
  check "the popover's webview drew its page" until_ok 20 popover_drawn
  echo "      the popover holds $(xt colours "$(xt named bridgewatch | head -1)") colours"
  shot 10-popover "$px" "$py" "$pw" "$ph"
fi
xt key "$KEY1"
check "the shortcut hides the popover the tray opened" until_ok 10 popover_hidden

# 6. A config reload replaces the shortcut: the old one no longer acts, the new one does.
write_config "$HOTKEY2"
check "the reload registers the new shortcut" until_ok 20 registered_twice
xt key "$KEY1"
sleep 1
check "the old shortcut no longer shows the popover" popover_hidden
xt key "$KEY2"
check "the new shortcut shows it" until_ok 10 popover_shown
xt key "$KEY2"
check "the new shortcut hides it" until_ok 10 popover_hidden

# 7. Pausing notifications from the tray, and resuming. Linux rebuilds the menu.
tray click "For 1 hour" >/dev/null
check "\"For 1 hour\" pauses notifications" until_ok 10 menu_has "'Notifications paused'"
tray click "Resume" >/dev/null
check "\"Resume\" resumes them" until_ok 10 menu_has "'Pause notifications'"

# 8. What the tray menu opens: the pipelines page, the config file, the log folder.
tray click "Open pipelines page" >/dev/null
check "\"Open pipelines page\" opens the project's pipelines" until_ok 10 asked_to_open "/acme/web/-/pipelines"
tray click "Open config file" >/dev/null
check "\"Open config file\" opens it" until_ok 10 asked_to_open "$cfg"
tray click "Open log folder" >/dev/null
check "\"Open log folder\" opens it" until_ok 10 asked_to_open "$BWH_RUN/home/.local/state/bridgewatch"

# 9. The login item, in this run's HOME. The menu and the config file follow the desktop.
login_item() { grep -rqsF -- "$APP" "$BWH_RUN/home/.config/autostart"; }
no_login_item() { ! login_item; }
tray click "Launch at login" >/dev/null
check "\"Launch at login\" registers the app" until_ok 10 login_item
check "the menu item is checked" until_ok 10 menu_has "toggle=checkmark:1"
check "the config file says so" until_ok 10 grep -q '^launch_at_login = true' "$cfg"
tray click "Launch at login" >/dev/null
check "\"Launch at login\" again removes it" until_ok 10 no_login_item
check "the menu item is unchecked again" until_ok 10 menu_has "toggle=checkmark:0"
check "the config file says so again" until_ok 10 grep -q '^launch_at_login = false' "$cfg"

# 10. The Settings window and the setup wizard.
tray click "Settings…" >/dev/null
check "\"Settings…\" opens the Settings window" until_ok 20 settings_shown
shot 20-settings
tray click "Setup wizard…" >/dev/null
check "\"Setup wizard…\" opens the wizard" until_ok 20 wizard_shown
shot 30-wizard

# 11. Quitting from the tray ends the run loop cleanly: exit 0, and the tray's image
# directory is gone.
icon_dir="$BWH_RUN/run/bridgewatch/tray-$app_pid"
tray click "Quit bridgewatch" >/dev/null
rc=0
for _ in $(seq 150); do kill -0 "$app_pid" 2>/dev/null || break; sleep 0.1; done
if kill -0 "$app_pid" 2>/dev/null; then
  fail "\"Quit bridgewatch\" ends the app" "still running after 15 s"
else
  wait "$app_pid" || rc=$?
  check "\"Quit bridgewatch\" ends the app with status 0" test "$rc" -eq 0
  check "the tray's image directory is removed on quit" test ! -e "$icon_dir"
fi
app_pid=""

echo
if [ "$fails" -eq 0 ]; then
  echo "e2e: every check passed; logs and captures in $BWH_RUN"
else
  echo "e2e: $fails check(s) failed; logs and captures in $BWH_RUN" >&2
fi
exit $((fails > 0))
