#!/usr/bin/env bash

# SPDX-FileCopyrightText: Distronode Corporation
#
# SPDX-License-Identifier: Apache-2.0

# Tests for download-release-asset.sh against a loopback stand-in that answers a
# scripted sequence of statuses. Needs bash, curl and python3; no network.
#
#   bash .github/scripts/download-release-asset.test.sh
#
# Run by ci.yml's `repo` job.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
script="$here/download-release-asset.sh"
work="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/download-test.XXXXXX")"
server_pid=""
cleanup() {
  [ -z "$server_pid" ] || { kill "$server_pid" 2>/dev/null || true; wait "$server_pid" 2>/dev/null || true; }
  rm -rf "$work"
}
trap cleanup EXIT

# The stand-in: two sources, /a and /b. Each answers its requests with the next
# status in $work/statuses-<a|b> (the last one repeats; "cut" is a 200 whose body
# stops short), on a 200 the body
# "payload" from /a and "payload-b" from /b, and counts its requests in
# $work/count-<a|b>. It records whether every
# request asked for application/octet-stream.
cat >"$work/server.py" <<'PY'
import http.server, pathlib, sys
work = pathlib.Path(sys.argv[1])
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        src = self.path.strip("/")[:1]
        statuses = (work / f"statuses-{src}").read_text().split()
        count = work / f"count-{src}"
        n = int(count.read_text()) if count.exists() else 0
        count.write_text(str(n + 1))
        if self.headers.get("Accept") != "application/octet-stream":
            (work / "bad-accept").write_text(self.headers.get("Accept", ""))
        auth = work / f"auth-{src}"
        auth.write_text(self.headers.get("Authorization", "none"))
        step = statuses[min(n, len(statuses) - 1)]
        if step == "cut":
            # A 200 whose body stops short: headers promise 100 bytes, 7 arrive,
            # and the connection closes.
            self.send_response(200)
            self.send_header("Content-Length", "100")
            self.end_headers()
            self.wfile.write(b"payload")
            self.close_connection = True
            return
        status = int(step)
        body = (b"payload" if src == "a" else b"payload-" + src.encode()) if status == 200 else b'{"message":"scripted"}'
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *a):
        pass
srv = http.server.HTTPServer(("127.0.0.1", 0), H)
(work / "port").write_text(str(srv.server_address[1]))
srv.serve_forever()
PY
python3 -I "$work/server.py" "$work" &
server_pid=$!
for _ in $(seq 50); do [ -s "$work/port" ] && break; sleep 0.1; done
base="http://127.0.0.1:$(cat "$work/port")"

failures=0
run() { # run <statuses of a> <statuses of b> <max secs> <sources...>: sets rc, err, a, b, secs
  printf '%s\n' "$1" >"$work/statuses-a"
  printf '%s\n' "$2" >"$work/statuses-b"
  local max="$3"
  shift 3
  rm -f "$work/count-a" "$work/count-b" "$work/out"
  local start=$SECONDS
  rc=0
  rm -f "$work/auth-a" "$work/auth-b"
  err="$(DOWNLOAD_PROTO='=http' DOWNLOAD_MAX_SECS="$max" DOWNLOAD_SHA256="${WANT:-}" \
    DOWNLOAD_GITHUB_TOKEN="${TOKEN:-}" DOWNLOAD_TOKEN_PREFIX="$base/a" \
    bash "$script" "$work/out" "$@" 2>&1)" || rc=$?
  secs=$((SECONDS - start))
  a="$(cat "$work/count-a" 2>/dev/null || echo 0)"
  b="$(cat "$work/count-b" 2>/dev/null || echo 0)"
}
check() { # check <name> <condition...>
  local name="$1"
  shift
  if "$@"; then echo "ok   $name"; else
    echo "FAIL $name (rc=$rc a=$a b=$b secs=$secs: $err)"
    failures=$((failures + 1))
  fi
}
says() { grep -qF "$1" <<<"$err"; }
lacks() { ! grep -qF "$1" <<<"$err"; }

run "504 504 200" "200" 120 "$base/a"
check "504, 504, then 200: downloaded on the third request" \
  test "$rc" -eq 0 -a "$a" -eq 3 -a "$(cat "$work/out" 2>/dev/null)" = payload

run "404" "200" 120 "$base/a"
check "a 404 fails on the first request, naming the status and the URL" \
  test "$rc" -ne 0 -a "$a" -eq 1 -a ! -e "$work/out"
check "  ...with one error line" says "::error::HTTP 404 from $base/a (not retried"

run "504" "200" 4 "$base/a"
check "504 every time: retried, then fails within the time bound" \
  test "$rc" -ne 0 -a "$a" -gt 1 -a "$secs" -le 15
check "  ...naming 504" says "::error::HTTP 504 from $base/a, still after retrying for up to 4s"

run "503 200" "200" 120 "$base/a"
check "a 503 is retried too" test "$rc" -eq 0 -a "$a" -eq 2

# ⛔ Each source's share must be at least 3 s for "retried" to be guaranteed. The
# script counts in bash's SECONDS, which ticks on the wall clock's whole seconds,
# so a first request that straddles a tick has already used one second of the
# share, and the 1 s delay then fits only if the share is over 2 s. With 4 s over
# two sources (2 s each) a run that started within a few milliseconds of a tick
# asked /a once (CI, 2026-12-16); 6 s over two leaves no such run.
run "504" "200" 6 "$base/a" "$base/b"
check "a source that keeps answering 504 hands over to the next, within the bound" \
  test "$rc" -eq 0 -a "$a" -gt 1 -a "$b" -eq 1 -a "$secs" -le 15
check "  ...with a warning for the first" says "::warning::HTTP 504 from $base/a"

run "404" "404" 120 "$base/a" "$base/b"
check "a 404 from every source fails with the last one's 404, one request each" \
  test "$rc" -ne 0 -a "$a" -eq 1 -a "$b" -eq 1
check "  ...naming it" says "::error::HTTP 404 from $base/b (not retried"

# A source that refuses the connection (nothing listens on the discard port) is
# retried within its share, then the next source is asked.
run "200" "200" 4 "http://127.0.0.1:9/a" "$base/b"
check "a refused connection is retried, then hands over to the next source" \
  test "$rc" -eq 0 -a "$b" -eq 1 -a "$secs" -le 15
check "  ...with a warning naming it" says "::warning::no usable answer from http://127.0.0.1:9/a (curl exit 7)"

run "200" "200" 120 "$base/a" "$base/b"
check "the first source that answers is the only one asked" test "$rc" -eq 0 -a "$a" -eq 1 -a "$b" -eq 0
check "every request asked for application/octet-stream" test ! -e "$work/bad-accept"

# A digest to hold each source to: a stale API asset id answers 200 with
# another version's file, and the next source must still be asked.
sha_b="$(printf 'payload-b' | { sha256sum 2>/dev/null || shasum -a 256; } | cut -d' ' -f1)"
WANT="$sha_b" run "200" "200" 120 "$base/a" "$base/b"
check "a source that delivers other bytes hands over to the next, whose file is kept" \
  test "$rc" -eq 0 -a "$a" -eq 1 -a "$b" -eq 1 -a "$(cat "$work/out" 2>/dev/null)" = payload-b
check "  ...with a warning naming both digests" says "expected $sha_b; trying the next source"
WANT="$sha_b" run "200" "200" 120 "$base/a"
check "the last source's wrong bytes fail, and no file is left" test "$rc" -ne 0 -a ! -e "$work/out"
check "  ...naming the digest it wanted" says "::error::$base/a delivered a file with sha256"

# A body that breaks off after a 200 is curl's failure, not a digest mismatch.
WANT="$sha_b" run "cut" "200" 120 "$base/a" "$base/b"
check "a 200 whose body breaks off hands over to the next source" \
  test "$rc" -eq 0 -a "$a" -eq 1 -a "$b" -eq 1 -a "$(cat "$work/out" 2>/dev/null)" = payload-b
check "  ...saying it broke off, with curl's exit" says "::warning::the transfer from $base/a broke off after HTTP 200 (curl exit"
check "  ...and not as a digest mismatch" lacks "delivered a file"
run "cut" "200" 120 "$base/a"
check "on the last source it is the error" says "::error::the transfer from $base/a broke off after HTTP 200 (curl exit"

# The token goes to the API's URL (here: /a) and to no other source.
TOKEN="made-up-token" run "403" "200" 120 "$base/a" "$base/b"
check "a token is sent to the API source only" \
  test "$rc" -eq 0 -a "$(cat "$work/auth-a")" = "Bearer made-up-token" -a "$(cat "$work/auth-b")" = none
check "  ...and never appears in the output" lacks "made-up-token"
run "200" "200" 120 "$base/a"
check "no token, no header" test "$(cat "$work/auth-a")" = none

[ "$failures" -eq 0 ] || { echo "$failures failed"; exit 1; }
echo "all passed"
