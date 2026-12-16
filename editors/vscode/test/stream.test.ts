// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from "vitest";

import { LineDecoder, MAX_LINE_BYTES, parseLine } from "../src/stream";
import { fixture } from "./helpers";

const SNAPSHOT_LINE = fixture("watch-deployed-with-failure.jsonl").trimEnd();
const NOTIFY_LINE = JSON.stringify({
  notify: { watch: "main-push", kind: "blocking_failure", pipeline_id: 2857464986, title: "main-push failed", body: "ca41ab2 failed\nverify:android: exit 1", url: null, key: "k" },
});

const kinds = (events: { kind: string }[]) => events.map((e) => e.kind);

describe("parseLine", () => {
  it("tells a snapshot from a notification", () => {
    expect(parseLine(SNAPSHOT_LINE).kind).toBe("snapshot");
    const n = parseLine(NOTIFY_LINE);
    expect(n.kind === "notify" && n.notification.title).toBe("main-push failed");
  });

  it("reports what is not JSON or not the shape, without quoting the line", () => {
    expect(parseLine("not json {")).toEqual({ kind: "malformed", reason: "not JSON" });
    expect(parseLine('{"secret": "glpat-abcdefghijklmnop"}')).toEqual({ kind: "malformed", reason: "snapshot.icon_state is not a string" });
    expect(parseLine('{"notify": 3}')).toEqual({ kind: "malformed", reason: "notify is not an object" });
    expect(parseLine("null")).toEqual({ kind: "malformed", reason: "snapshot is not an object" });
  });
});

describe("LineDecoder", () => {
  it("joins a line that arrives in pieces", () => {
    const d = new LineDecoder();
    const cut = 1000;
    expect(d.push(Buffer.from(SNAPSHOT_LINE.slice(0, cut)))).toEqual([]);
    expect(d.push(Buffer.from(SNAPSHOT_LINE.slice(cut, cut + 7)))).toEqual([]);
    expect(kinds(d.push(Buffer.from(`${SNAPSHOT_LINE.slice(cut + 7)}\n${NOTIFY_LINE}\n`)))).toEqual(["snapshot", "notify"]);
    expect(d.end()).toEqual([]);
  });

  it("keeps a UTF-8 character split across chunks whole", () => {
    const line = Buffer.from(`${JSON.stringify({ notify: { watch: "w", kind: "token", pipeline_id: 0, title: "café ✓", body: "", url: null } })}\n`);
    const at = line.indexOf(Buffer.from("✓")) + 1;
    const d = new LineDecoder();
    expect(d.push(line.subarray(0, at))).toEqual([]);
    const [e] = d.push(line.subarray(at));
    expect(e.kind === "notify" && e.notification.title).toBe("café ✓");
  });

  it("skips blank lines, strips CRLF and reads a last line with no newline", () => {
    const d = new LineDecoder();
    expect(kinds(d.push(Buffer.from(`\n  \n${NOTIFY_LINE}\r\n${NOTIFY_LINE}`)))).toEqual(["notify"]);
    expect(kinds(d.end())).toEqual(["notify"]);
  });

  it("reports a malformed line and carries on with the next", () => {
    const d = new LineDecoder();
    expect(kinds(d.push(Buffer.from(`{"half": \n${NOTIFY_LINE}\n`)))).toEqual(["malformed", "notify"]);
  });

  it("drops a line that grows past the limit, once, and reads the next", () => {
    const d = new LineDecoder();
    const big = Buffer.alloc(MAX_LINE_BYTES + 1, 0x61);
    expect(d.push(big)).toEqual([]);
    expect(d.push(Buffer.from("aaaa"))).toEqual([]);
    expect(d.push(Buffer.from(`tail\n${NOTIFY_LINE}\n`))).toEqual([
      { kind: "malformed", reason: `a line longer than ${MAX_LINE_BYTES} bytes` },
      expect.objectContaining({ kind: "notify" }),
    ]);
    // An overflow the stream ends inside is still reported.
    d.push(big);
    expect(d.end()).toEqual([{ kind: "malformed", reason: `a line longer than ${MAX_LINE_BYTES} bytes` }]);
  });
});
