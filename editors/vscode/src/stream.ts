// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// `bridgewatch watch --json` writes one JSON object per line: a Snapshot on each change
// and `{"notify": {...}}` per notification. A pipe hands those lines over in chunks of any
// size, so a line can arrive in pieces and a chunk can end in the middle of a UTF-8
// character. This turns the chunks back into events, one per complete line.

import { StringDecoder } from "node:string_decoder";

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

export class LineDecoder {
  private readonly decoder = new StringDecoder("utf8");
  private pending = "";
  private overflowed = false;

  /** Feed one chunk; returns the events of every line it completed. */
  push(chunk: Buffer): StreamEvent[] {
    const events: StreamEvent[] = [];
    const parts = (this.pending + this.decoder.write(chunk)).split("\n");
    this.pending = parts.pop() as string;
    for (const raw of parts) this.take(raw, events);
    if (Buffer.byteLength(this.pending) > MAX_LINE_BYTES) {
      this.pending = "";
      this.overflowed = true;
    }
    return events;
  }

  /** The stream ended: a last line without a newline still counts. */
  end(): StreamEvent[] {
    const events: StreamEvent[] = [];
    this.take(this.pending + this.decoder.end(), events);
    this.pending = "";
    return events;
  }

  private take(raw: string, events: StreamEvent[]): void {
    if (this.overflowed) {
      // The rest of a line already dropped for its length.
      this.overflowed = false;
      events.push({ kind: "malformed", reason: `a line longer than ${MAX_LINE_BYTES} bytes` });
      return;
    }
    const line = raw.replace(/\r$/, "").trim();
    if (line !== "") events.push(parseLine(line));
  }
}
