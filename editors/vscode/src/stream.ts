// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// The CLI's output as Node hands it over: chunks of bytes, which can end in the middle of
// a line or of a UTF-8 character. The lines and what they say are read in events.ts, which
// the Claude Code plugin reads too.

import { StringDecoder } from "node:string_decoder";

import { LineSplitter, type StreamEvent, lineEvents } from "./events";

export { MAX_LINE_BYTES, type StreamEvent, parseLine } from "./events";

/** Splits a byte stream into text lines; a dropped line comes back as `OVERFLOWED`. */
export class TextLines {
  private readonly decoder = new StringDecoder("utf8");
  private readonly lines = new LineSplitter();

  /** Feed one chunk; returns every line it completed, without the newline. */
  push(chunk: Buffer): string[] {
    return this.lines.push(this.decoder.write(chunk));
  }

  /** The stream ended: the last line, even without a newline (`""` when there is none). */
  end(): string {
    return this.lines.end(this.decoder.end());
  }
}

/** `watch --json` output, a chunk at a time, as events. */
export class LineDecoder {
  private readonly lines = new TextLines();

  /** Feed one chunk; returns the events of every line it completed. */
  push(chunk: Buffer): StreamEvent[] {
    return lineEvents(this.lines.push(chunk));
  }

  /** The stream ended: a last line without a newline still counts. */
  end(): StreamEvent[] {
    return lineEvents([this.lines.end()]);
  }
}
