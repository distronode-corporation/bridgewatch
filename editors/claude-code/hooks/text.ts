// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// Names of branches, jobs and commits, a job's log and the CLI's messages are written by
// other people. They are shown as text and as nothing else: what a terminal would act on,
// and what nobody could see, is taken out here, before any of it is drawn.

/** The longest text shown, in characters. */
export const MAX_TEXT = 200;

// An escape sequence with everything that belongs to it: first the kinds that carry a text
// of their own up to an end mark (a window title, a link, a clipboard write), then the ones
// that end with a letter (colours, cursor moves), then the short ones. One without its end
// mark loses only its start, so what is behind it is still seen.
const SEQUENCES = /(?:\x1b[\]PX^_]|[\x9d\x90\x98\x9e\x9f])[^\x1b\x07\x9c]*(?:\x1b\\|\x07|\x9c)|(?:\x1b\[|\x9b)[0-?]*[ -/]*[@-~]?|\x1b[ -/]*[0-~]?/g;
/** Everything that ends a line or a word; U+FEFF is a space by name only. */
const SPACES = /(?:[^\S\ufeff]|\x85)+/g;
/** What is left of the control characters, and every character that is not seen or that turns the direction of the text around. */
const UNSEEN = /[\p{Cc}\p{Cf}\p{Default_Ignorable_Code_Point}]/gu;
/** Half of a character: one cut in two, or one that never was whole. */
const HALVES = /\p{Cs}/gu;

/** `text` as one line that can be drawn: see the top of this file. Longer than `max`, it ends in "…". */
export function plain(text: string, max = MAX_TEXT): string {
  // Cut first, so the work does not grow with what somebody else sent.
  const clean = text.slice(0, max * 10).replace(SEQUENCES, "").replace(SPACES, " ").replace(UNSEEN, "").replace(HALVES, "\ufffd").trim();
  const characters = [...clean];
  return characters.length > max || text.length > max * 10 ? `${characters.slice(0, max - 1).join("")}…` : clean;
}
