// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

/**
 * Every configuration key the settings pane can edit, and how.
 *
 * This is the list the parity test walks. A key that exists in
 * `config.schema.json` and not here means the settings pane silently cannot
 * edit part of the file; a key here and not in the schema means a control
 * writes something the core will reject. Both fail `npm test` with the path
 * named, which is the only reason this file is an explicit array rather than
 * something derived at runtime: a derived registry would agree with the schema
 * by construction and prove nothing.
 *
 * Paths use the same spelling as the schema walk:
 *   * `accounts.*`         a dictionary table, one wildcard segment
 *   * `watches.*`          an array of tables
 *   * `watches.*.jobs.*`   a dictionary whose keys are the user's patterns, so
 *                          the whole table is ONE leaf, edited as ordered rows
 *
 * A control renders and writes exactly one of these; nothing in a Svelte
 * component may invent a path.
 */

import { providerName } from "../providers";
import type { Provider } from "../types";

/** Which settings tab a key lives on. */
export type Tab = "accounts" | "watches" | "icon" | "verdict" | "ui" | "log";

/**
 * How a key is edited.
 *
 * `token` and `project` are composites rather than a plain field because the
 * underlying schema node is a union: `accounts.*.token` is one of five table
 * shapes, and `watches.*.project` is a number or a path.
 */
export type Control =
  | "text"
  | "textarea"
  | "number"
  | "boolean"
  | "select"
  | "list"
  | "token"
  | "project"
  | "jobs"
  | "states";

/**
 * What an emptied text control means for this key.
 *
 * ⛔ The two answers are not interchangeable and the wrong one is dangerous.
 * `unset` removes the key, so the core's default comes back — which is right
 * for a key whose default is "off" and WRONG for `dive.bridges`, whose default
 * is `"*"`: clearing a field hinted `"" is none` reinstated a dive into every
 * bridge of every pipeline, i.e. the opposite of what was asked, at a cost of
 * one API call per bridge per tick.
 */
export type EmptyMeans = "unset" | "empty";

/** One editable key. */
export interface RegistryEntry {
  /** Dotted path, wildcards as `*`. */
  path: string;
  /** Which tab renders it. */
  tab: Tab;
  /** Which control renders it. */
  control: Control;
  /** The field label. */
  label: string;
  /** One line under the field. Kept short: the config file has the prose. */
  hint?: string;
  /** For `select`, the allowed values in the order they are offered. */
  options?: string[];
  /**
   * What clearing the control writes. Defaults to `unset`, which is right for
   * every key whose default is absence; say `empty` where the empty string is
   * itself a value the user can mean.
   *
   * ⚠ A `number` control is the exception: cleared, it writes NOTHING unless
   * its entry says `unset` explicitly, because most numbers have a default a
   * blank field must not reinstate by removing the key.
   */
  emptyMeans?: EmptyMeans;
  /**
   * The one provider this key means something for. Absent: both.
   *
   * ⚠ Applicability is DATA, and it only ever de-emphasises. A key for the
   * other provider is still rendered and still editable: config.toml is the
   * source of truth, the GUI exposes every key, and somebody who moved a watch
   * from one account to another has to be able to see the value that came with
   * it and clear it. Hiding or disabling it would strand exactly that value.
   */
  provider?: Provider;
  /** Why the key is inert on the other provider, in one line. Required with `provider`. */
  providerNote?: string;
}

export const REGISTRY: RegistryEntry[] = [
  // --- Accounts ----------------------------------------------------------
  {
    path: "accounts.*.provider",
    tab: "accounts",
    control: "select",
    label: "Provider",
    options: ["gitlab", "github"],
    // Changing it changes what the other account fields mean: the base URL, the
    // API path and the auth header all default per provider, and a github
    // account reads `Authorization: Bearer` and nothing else.
    hint: "GitLab CI, or GitHub Actions. The base URL, API path and auth header follow it.",
  },
  {
    path: "accounts.*.base_url",
    tab: "accounts",
    control: "text",
    label: "Base URL",
    hint: "Instance root, no trailing slash. GitLab: self-managed welcome. GitHub: https://api.github.com, or an Enterprise Server root.",
  },
  {
    path: "accounts.*.api_path",
    tab: "accounts",
    control: "text",
    label: "API path",
    hint: "Overridable for proxies that mount the API elsewhere.",
  },
  {
    path: "accounts.*.token",
    tab: "accounts",
    control: "token",
    label: "Token source",
    hint: "Never the token itself. bridgewatch will not store a credential in this file.",
  },
  {
    path: "accounts.*.header",
    tab: "accounts",
    control: "select",
    label: "Auth header",
    options: ["PRIVATE-TOKEN", "Authorization: Bearer"],
  },
  {
    path: "accounts.*.timeout_secs",
    tab: "accounts",
    control: "number",
    label: "Timeout (s)",
  },
  {
    path: "accounts.*.rate_limit_backoff.max_secs",
    tab: "accounts",
    control: "number",
    label: "Backoff ceiling (s)",
    hint: "How far the poll interval may grow after rate limiting.",
  },
  {
    path: "accounts.*.actions",
    tab: "accounts",
    control: "boolean",
    label: "Allow retry and play",
    // Turning it on is one of the changes the shell asks about before writing
    // (`guard::sensitive_changes`): it is what makes this app a writer.
    hint: "Offer Retry on failed jobs and Play on manual ones. Needs the api scope on GitLab, Actions: write on GitHub.",
  },

  // --- Watches -----------------------------------------------------------
  { path: "watches.*.id", tab: "watches", control: "text", label: "Id" },
  {
    path: "watches.*.name",
    tab: "watches",
    control: "text",
    label: "Name",
    hint: "Shown instead of the id. The id stays what --watch and the state files use.",
  },
  { path: "watches.*.account", tab: "watches", control: "select", label: "Account" },
  {
    path: "watches.*.project",
    tab: "watches",
    control: "project",
    label: "Project",
    hint: "GitLab: numeric id, or group/path (URL-encoded for you). GitHub: owner/repo.",
  },
  {
    path: "watches.*.ref",
    tab: "watches",
    control: "text",
    label: "Ref",
    hint: 'Exact (main), glob (pf/*) or regex (re:^release/.*$).',
  },
  {
    path: "watches.*.workflow",
    tab: "watches",
    control: "text",
    label: "Workflow",
    hint: "GitHub only: one workflow file (ci.yml) or id. Empty watches every workflow.",
    provider: "github",
    providerNote: "Ignored on a GitLab account: a GitLab project has no workflows to choose between.",
  },
  {
    path: "watches.*.group",
    tab: "watches",
    control: "select",
    label: "One row is",
    options: ["run", "commit"],
    hint: 'GitHub only: "run" is one workflow run; "commit" folds a push\'s runs into one row, each run a bridge.',
    provider: "github",
    providerNote: "Ignored on a GitLab account: one GitLab pipeline already is the whole commit.",
  },
  {
    path: "watches.*.fan_out_secs",
    tab: "watches",
    control: "number",
    label: "Commit window (s)",
    hint: 'With "commit": runs of one commit this close to its newest are one row. Empty is 90.',
    // Stated rather than defaulted: a NUMBER control writes nothing when
    // cleared unless its entry opts in, and absence is this key's default.
    emptyMeans: "unset",
    provider: "github",
    providerNote: "Ignored on a GitLab account: it is the window of a GitHub commit group.",
  },
  {
    path: "watches.*.expect",
    tab: "watches",
    control: "list",
    label: "Expected workflows",
    hint: 'With "commit": workflow files (ci.yml) every row must hold; one that never ran reads dead.',
    provider: "github",
    providerNote: "Ignored on a GitLab account: a trigger job that created no child already reads dead.",
  },
  {
    path: "watches.*.sources",
    tab: "watches",
    control: "list",
    label: "Sources",
    hint: "Pipeline sources (GitLab) or workflow events (GitHub) to accept. Empty means all of them.",
  },
  {
    path: "watches.*.mine",
    tab: "watches",
    control: "boolean",
    label: "Only my pipelines",
    hint: "Only what you started: the signed-in user, or the token's owner. GitLab asks by username, GitHub by actor.",
  },
  {
    path: "watches.*.role",
    tab: "watches",
    control: "select",
    label: "Role",
    options: ["primary", "secondary"],
    hint: "Primary drives the tray icon and may notify. Secondary is rows only.",
  },
  { path: "watches.*.show.max_rows", tab: "watches", control: "number", label: "Max rows" },
  {
    path: "watches.*.show.settled",
    tab: "watches",
    control: "number",
    label: "Settled rows",
    hint: "Unsettled pipelines are always shown; this is how many finished ones join them.",
  },
  {
    path: "watches.*.show.jobs",
    tab: "watches",
    control: "select",
    label: "Jobs shown",
    // "" is "inherit": the key is removed and `ui.jobs` decides.
    options: ["", "failures", "all"],
    hint: "Empty follows the UI tab's setting.",
  },
  { path: "watches.*.poll.live_secs", tab: "watches", control: "number", label: "Poll while live (s)" },
  { path: "watches.*.poll.idle_secs", tab: "watches", control: "number", label: "Poll while idle (s)" },
  {
    path: "watches.*.dive.bridges",
    tab: "watches",
    control: "text",
    label: "Dive into bridges",
    hint: 'Glob over trigger-job names, or workflow names on a GitHub commit group. "*" is all, "" is none.',
    // ⛔ The default is `"*"`. Removing the key to mean "none" would turn the
    // dive back on for every bridge, which is what the hint promises it stops.
    emptyMeans: "empty",
    // ⚠ Not marked for one provider: on GitHub it selects workflows under
    // `group = "commit"` and is inert under `run`, which `config::validate`
    // says in a warning. Applicability here is per provider, and dimming it on
    // every GitHub watch would be wrong for exactly the watches that use it.
  },
  {
    path: "watches.*.dive.exclude",
    tab: "watches",
    control: "list",
    label: "Dive exclusions",
    hint: "Names to skip even when the glob matches: trigger jobs, or workflows on a GitHub commit group.",
  },
  {
    path: "watches.*.dive.depth",
    tab: "watches",
    control: "number",
    label: "Dive depth",
    provider: "gitlab",
    providerNote: "Ignored on a GitHub account: GitHub has no nested runs to walk.",
  },
  {
    path: "watches.*.dive.only_when",
    tab: "watches",
    control: "text",
    label: "Dive only when",
    hint: 'A bridge status, e.g. "failed". Keeps a noisy secondary watch cheap.',
  },
  {
    path: "watches.*.deploy_markers",
    tab: "watches",
    control: "list",
    label: "Deploy markers",
    hint: 'Job names or "re:" patterns. The first one listed that has a success means deployed.',
  },
  {
    path: "watches.*.sibling_failure",
    tab: "watches",
    control: "select",
    label: "Sibling failure",
    options: ["downgrade", "fail", "ignore"],
  },
  {
    path: "watches.*.post_deploy_failure",
    tab: "watches",
    control: "select",
    label: "Post-deploy failure",
    options: ["downgrade", "fail", "ignore"],
  },
  {
    path: "watches.*.eta",
    tab: "watches",
    control: "boolean",
    label: "Deploy ETA",
    hint: "Learn how long this watch's deploys take and show it on a running row. Needs deploy markers.",
  },
  {
    path: "watches.*.jobs.*",
    tab: "watches",
    control: "jobs",
    label: "Job class overrides",
    hint: "Matched in file order, first wins, so the rows' order is the rule.",
  },
  // Shown under a "Notifications" heading, so the labels carry no "Notify:" prefix.
  { path: "watches.*.notify.deployed", tab: "watches", control: "boolean", label: "Deployed" },
  {
    path: "watches.*.notify.blocking_failure",
    tab: "watches",
    control: "boolean",
    label: "Blocking failure",
  },
  { path: "watches.*.notify.finished", tab: "watches", control: "boolean", label: "Finished" },
  { path: "watches.*.notify.started", tab: "watches", control: "boolean", label: "Started" },
  {
    path: "watches.*.notify.gate_opened",
    tab: "watches",
    control: "boolean",
    label: "Gate opened",
  },
  {
    path: "watches.*.notify.recovered",
    tab: "watches",
    control: "boolean",
    label: "Fixed again",
    hint: "When a failing watch passes. It replaces that pipeline's other notifications.",
  },
  {
    path: "watches.*.notify.title",
    tab: "watches",
    control: "text",
    label: "Title",
    hint: "MiniJinja over the verdict view model.",
  },
  {
    path: "watches.*.notify.body",
    tab: "watches",
    control: "text",
    label: "Body",
    hint: "default('…', true): the second argument is load-bearing on an empty list.",
  },
  {
    path: "watches.*.notify.click",
    tab: "watches",
    control: "select",
    label: "Click opens",
    options: ["first_failure_or_pipeline", "pipeline", "marker_job", "none"],
  },

  // --- Icon --------------------------------------------------------------
  {
    path: "icon.mode",
    tab: "icon",
    control: "select",
    label: "Mode",
    options: ["auto", "template", "color"],
    hint: "auto: template on macOS, colour elsewhere.",
  },
  {
    path: "icon.theme",
    tab: "icon",
    control: "text",
    label: "Theme",
    hint: "builtin, or a directory of <glyph>.png (or <glyph>@1x.png) overrides, named for the glyph a state draws.",
  },
  {
    path: "icon.states.*",
    tab: "icon",
    control: "states",
    label: "State glyphs",
    hint: "Remap a state onto another symbol: question, octagon, triangle, check, check-outline, arrows, slash, hourglass.",
  },

  // --- Verdict -----------------------------------------------------------
  {
    path: "verdict.script",
    tab: "verdict",
    control: "text",
    label: "Script path",
    hint: "A .rhai script replacing the built-in icon-state rules. ~ is expanded.",
  },
  {
    path: "verdict.script_source",
    tab: "verdict",
    control: "textarea",
    label: "Inline script",
    hint: "Takes precedence over the path. A script that errors yields unknown, never a confident wrong colour.",
  },

  // --- UI ----------------------------------------------------------------
  { path: "ui.popover.width", tab: "ui", control: "number", label: "Popover width" },
  { path: "ui.popover.max_height", tab: "ui", control: "number", label: "Popover max height" },
  {
    path: "ui.popover.hide_on_blur",
    tab: "ui",
    control: "boolean",
    label: "Hide on blur",
  },
  {
    path: "ui.theme_css",
    tab: "ui",
    control: "text",
    label: "Theme CSS",
    hint: "Path to a stylesheet appended after the built-in theme.",
  },
  {
    path: "ui.jobs",
    tab: "ui",
    control: "select",
    label: "Jobs shown",
    options: ["failures", "all"],
    hint: "Every job of a pipeline, or only the ones that decide the verdict.",
  },
  { path: "ui.launch_at_login", tab: "ui", control: "boolean", label: "Launch at login" },
  {
    path: "ui.hotkey",
    tab: "ui",
    control: "text",
    label: "Global shortcut",
    hint: "Shows or hides the popover from anywhere, e.g. CmdOrCtrl+Shift+B. Empty for none. Not on Wayland: there it fires only while an X11 window has the focus.",
  },
  {
    path: "ui.commit_titles",
    tab: "ui",
    control: "boolean",
    label: "Commit titles",
    hint: "Each row shows its commit's first line. On GitLab that is one request per new commit, a few per poll.",
  },
  {
    path: "ui.send_crash_reports",
    tab: "ui",
    control: "boolean",
    label: "Send crash reports",
    hint: "Off until you turn it on. A report holds the error, where it happened and the versions, with your home folder's name taken out of paths.",
  },

  // --- Log ---------------------------------------------------------------
  {
    path: "log.level",
    tab: "log",
    control: "select",
    label: "Log level",
    options: ["error", "warn", "info", "debug", "trace"],
    hint: "RUST_LOG wins when it is set.",
  },
  {
    path: "log.keep_requests",
    tab: "log",
    control: "number",
    label: "Requests kept",
    hint: "How many recent API calls the debug pane shows.",
  },
];

/**
 * Why `entry` is inert for an account of `provider`, or null when it applies
 * (including when the provider is not known yet, since nothing is inert then).
 */
export function inapplicableNote(entry: RegistryEntry, provider: Provider | null | undefined): string | null {
  if (!entry.provider || !provider || entry.provider === provider) return null;
  return entry.providerNote ?? `Only used by ${providerName(entry.provider)} accounts.`;
}

/** The provider an account in the parsed document talks to; an account without the key is gitlab. */
export function providerOf(account: unknown): Provider {
  const p = (account as { provider?: unknown } | null | undefined)?.provider;
  return p === "github" ? "github" : "gitlab";
}

/** The registry entries on one tab, in declaration order. */
export function entriesFor(tab: Tab): RegistryEntry[] {
  return REGISTRY.filter((e) => e.tab === tab);
}

/** Look one up by path. Throws rather than returning undefined: a control that
 * asks for a path the registry does not hold is a bug, not a state. */
export function entry(path: string): RegistryEntry {
  const found = REGISTRY.find((e) => e.path === path);
  if (!found) throw new Error(`no registry entry for ${path}`);
  return found;
}

/** The concrete path for a wildcard entry, e.g. `watches.*.id` at index 2. */
export function concretePath(path: string, ...keys: (string | number)[]): string {
  let i = 0;
  return path.replace(/\*/g, () => {
    const key = keys[i++];
    if (key === undefined) throw new Error(`not enough keys for ${path}`);
    // A key holding a dot has to be quoted, which is what the core's
    // `split_path` expects: `watches.0.jobs."kics-iac-sast"`.
    return typeof key === "number" || !String(key).includes(".")
      ? String(key)
      : JSON.stringify(String(key));
  });
}
