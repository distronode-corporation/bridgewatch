// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// `bridgewatch watch --json` writes one JSON object per line: a Snapshot on each change
// and `{"notify": {...}}` per notification. A pipe hands those lines over in pieces of any
// size. This puts the lines back together and reads each as an event.

import { type Notification, type Snapshot, ShapeError, notification, snapshot } from "./snapshot";

export type StreamEvent =
  | { kind: "snapshot"; snapshot: Snapshot }
  | { kind: "notify"; notification: Notification }
  /** A line that is not JSON, or not a shape the CLI documents. The reason never quotes the line. */
  | { kind: "malformed"; reason: string };

/**
 * The longest line kept while waiting for its end. A real snapshot is tens of
 * kilobytes; a program that writes megabytes without a newline is not the CLI, and its
 * output is dropped rather than held in memory.
 */
export const MAX_LINE_BYTES = 8 * 1024 * 1024;

export function parseLine(line: string): StreamEvent {
  let value: unknown;
  try {
    value = JSON.parse(line);
  } catch {
    return { kind: "malformed", reason: "not JSON" };
  }
  try {
    if (typeof value === "object" && value !== null && "notify" in value) {
      return { kind: "notify", notification: notification((value as { notify: unknown }).notify) };
    }
    return { kind: "snapshot", snapshot: snapshot(value) };
  } catch (e) {
    // Only ShapeError reaches here: the parsers throw nothing else.
    return { kind: "malformed", reason: (e as ShapeError).message };
  }
}

/** What {@link LineSplitter} returns for a line it dropped: a newline, which no line it splits can contain. */
export const OVERFLOWED = "\n";

const utf8 = new TextEncoder();

/**
 * Splits text that arrives in pieces into lines. Only the new text of each piece is
 * scanned for newlines, and the bytes held for the unfinished line are counted as they
 * arrive, so a long line costs linear work. A line over {@link MAX_LINE_BYTES} comes back
 * as {@link OVERFLOWED}, once, however it arrived: in one piece or in many.
 */
export class LineSplitter {
  private parts: string[] = [];
  private bytes = 0;
  private overflowed = false;

  /** Feed one piece; returns every line it completed, without the newline. */
  push(text: string): string[] {
    const lines: string[] = [];
    let from = 0;
    for (let nl = text.indexOf("\n"); nl !== -1; nl = text.indexOf("\n", from)) {
      this.add(text.slice(from, nl));
      lines.push(this.finish());
      from = nl + 1;
    }
    this.add(text.slice(from));
    return lines;
  }

  /** The stream ended, with `text` last: the last line, even without a newline (`""` when there is none). */
  end(text = ""): string {
    this.add(text);
    return this.finish();
  }

  private add(text: string): void {
    if (this.overflowed) return;
    this.bytes += utf8.encode(text).length;
    if (this.bytes > MAX_LINE_BYTES) {
      this.parts = [];
      this.overflowed = true;
    } else {
      this.parts.push(text);
    }
  }

  private finish(): string {
    const line = this.overflowed ? OVERFLOWED : this.parts.join("");
    this.parts = [];
    this.bytes = 0;
    this.overflowed = false;
    return line;
  }
}

/** The events of complete lines of `watch --json`, as {@link LineSplitter} returns them. */
export function lineEvents(lines: string[]): StreamEvent[] {
  const events: StreamEvent[] = [];
  for (const raw of lines) {
    if (raw === OVERFLOWED) {
      events.push({ kind: "malformed", reason: `a line longer than ${MAX_LINE_BYTES} bytes` });
      continue;
    }
    const line = raw.replace(/\r$/, "").trim();
    if (line !== "") events.push(parseLine(line));
  }
  return events;
}
