// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

/**
 * The wizard's pure logic: step list, client-side validation, and the
 * mapping from what the form holds to `WizardAnswers`.
 *
 * The validation mirrors `bridgewatch_core::wizard::validate_answers` so a
 * user hears about a problem on the page that has it, before any request.
 * The core validates again on preview and save and is the authority; its
 * `StepIssue`s are shown on the page they name.
 */

import type { OwnTokenStatus } from "../../lib/own-token";
import { PROVIDER_DEFAULTS, cliName, defaultBaseUrl, providerName } from "../../lib/providers";
import { relativeAge } from "../../lib/format";
import type {
  NotifyAnswers,
  ProjectRef,
  Provider,
  QuickWatch,
  RecentProject,
  TokenSource,
  WizardAnswers,
  WizardStepId,
} from "./api";

export type StepId = WizardStepId | "review";

export interface StepInfo {
  id: StepId;
  title: string;
  /** Short label for the stepper. */
  label: string;
}

export const STEPS: readonly StepInfo[] = [
  { id: "account", title: "Connect to GitLab", label: "Account" },
  { id: "project", title: "Choose a project", label: "Project" },
  { id: "watch", title: "What to watch", label: "Watch" },
  { id: "deploy", title: "Deploy detection", label: "Deploy" },
  { id: "preferences", title: "Notifications and polling", label: "Preferences" },
  { id: "review", title: "Review config.toml", label: "Review" },
];

/** The account step's title, which names the provider being connected to. */
export function stepTitle(step: StepInfo, provider: Provider): string {
  if (step.id === "account" && provider === "github") return "Connect to GitHub";
  return step.title;
}

/**
 * Where the token comes from. `oauth` is "Sign in with GitHub/GitLab" (the
 * device flow; the shell stores the tokens). `cli` is the provider's own CLI
 * keyring item: glab's for GitLab, gh's for GitHub (its radio carries the
 * CLI's name).
 */
export type TokenMode = "oauth" | "cli" | "paste" | "env" | "command";

/**
 * The keyring service the provider's CLI keeps a host's token under, with an
 * EMPTY user in both cases: `glab:<host>:token` (`glab_service_for` in the
 * core) and `gh:<web host>` (`gh_service_for`), where the empty-user item is
 * gh's active-account slot, the one `gh auth switch` moves. A GitHub API host
 * loses one leading `api.`, because gh names the WEB host. Null without a host.
 */
export function cliKeyringService(provider: Provider, baseUrl: string): string | null {
  // ⛔ Normalised as the core's `oauth::host_of` does (lowercase, no default
  // port, no userinfo), so Settings names the same keyring item the shell reads.
  const match = /^(https?):\/\/([^/?#]+)/i.exec(baseUrl.trim());
  if (!match || match[2].includes("@")) return null;
  const defaultPort = match[1].toLowerCase() === "https" ? ":443" : ":80";
  const authority = match[2].toLowerCase();
  const host = authority.endsWith(defaultPort) ? authority.slice(0, -defaultPort.length) : authority;
  if (provider === "github") {
    const web = host.startsWith("api.") ? host.slice(4) : host;
    return web ? `gh:${web}` : null;
  }
  return `glab:${host}:token`;
}

/** The live poll interval a new watch starts at (see `PROVIDER_DEFAULTS`). */
function defaultLiveSecs(provider: Provider): number {
  return PROVIDER_DEFAULTS[provider].live_secs;
}

/** The GitLab pipeline sources the watch step offers. The core knows more; these are the useful ones. */
export const SOURCE_CHOICES: readonly { value: string; label: string }[] = [
  { value: "push", label: "Push" },
  { value: "merge_request_event", label: "Merge requests" },
  { value: "web", label: "Run from the web UI" },
  { value: "schedule", label: "Scheduled" },
  { value: "api", label: "API" },
  { value: "trigger", label: "Trigger token" },
];

/** The GitHub workflow events the watch step offers, all in the core's `KNOWN_GITHUB_EVENTS`. */
export const GITHUB_SOURCE_CHOICES: readonly { value: string; label: string }[] = [
  { value: "push", label: "Push" },
  { value: "pull_request", label: "Pull requests" },
  { value: "schedule", label: "Scheduled" },
  { value: "workflow_dispatch", label: "Run manually (workflow_dispatch)" },
  { value: "release", label: "Release" },
  { value: "merge_group", label: "Merge queue" },
];

export function sourceChoices(provider: Provider): readonly { value: string; label: string }[] {
  return provider === "github" ? GITHUB_SOURCE_CHOICES : SOURCE_CHOICES;
}

export const LIVE_SPEEDS: readonly { value: number; label: string }[] = [
  { value: 5, label: "Every 5 s (default)" },
  { value: 10, label: "Every 10 s" },
  { value: 20, label: "Every 20 s" },
  { value: 30, label: "Every 30 s" },
  { value: 60, label: "Every 60 s" },
];

/** GitHub's choices: nothing faster than 10 s, and 30 s marked as its default. */
export const GITHUB_LIVE_SPEEDS: readonly { value: number; label: string }[] = [
  { value: 10, label: "Every 10 s" },
  { value: 20, label: "Every 20 s" },
  { value: 30, label: "Every 30 s (default)" },
  { value: 60, label: "Every 60 s" },
];

export function liveSpeeds(provider: Provider): readonly { value: number; label: string }[] {
  return provider === "github" ? GITHUB_LIVE_SPEEDS : LIVE_SPEEDS;
}

/** `TOKEN_PREFIXES` in the core. Anything carrying one is a token, not a pointer to one. */
export const TOKEN_PREFIXES = [
  "glpat-",
  "glptt-",
  "gldt-",
  "glrt-",
  "glrtr-",
  "glcbt-",
  "glsoat-",
  "glffct-",
  "glimt-",
  "glagent-",
  "gloas-",
  "glft-",
  "glsa-",
  "go-keyring-base64:",
  "go-keyring-encoded:",
] as const;

/**
 * `GITHUB_TOKEN_PREFIXES` in the core, checked only for a GitHub account (as
 * the core does), so a GitLab answer is judged exactly as it always was.
 */
export const GITHUB_TOKEN_PREFIXES = ["ghp_", "github_pat_", "gho_", "ghu_", "ghs_", "ghr_"] as const;

export function findTokenPrefix(text: string, provider: Provider = "gitlab"): string | null {
  const own = TOKEN_PREFIXES.find((prefix) => text.includes(prefix));
  if (own) return own;
  if (provider !== "github") return null;
  return GITHUB_TOKEN_PREFIXES.find((prefix) => text.includes(prefix)) ?? null;
}

/**
 * What a sign-in started with: the instance, the client id ("" = the built-in
 * application) and the account name it is stored under.
 */
export interface SignInStart {
  base: string;
  clientId: string;
  account: string;
}

/** The form's state, flat and serialisable. */
export interface Draft {
  /** Which CI provider. GitLab first and the default, so its path is unchanged. */
  provider: Provider;
  account: string;
  /** False until the user edits the account name; until then it follows the URL. */
  accountEdited: boolean;
  /** `hosted` is gitlab.com or github.com; `self-managed` a GitLab instance or GitHub Enterprise. */
  instance: "hosted" | "self-managed";
  selfManagedUrl: string;
  tokenMode: TokenMode;
  /** The provider CLI's keyring source (glab's or gh's), when detection found one. */
  cliSource: TokenSource | null;
  /** Pasted token. Lives only in memory, goes only to the shell as `secret`. */
  secret: string;
  /** Re-running on a config that already uses bridgewatch's own keyring entry: an empty paste keeps it. */
  ownStored: boolean;
  /**
   * The instance that stored token belongs to (the file's base_url when the wizard opened).
   * ⛔ The token is bound to it: on any other instance an empty paste keeps nothing.
   */
  ownStoredFor: string | null;
  envVar: string;
  commandText: string;
  /** Sign in: a client id of the user's own; empty is the host's built-in application. */
  oauthClientId: string;
  /** Sign in: who signed in on this page, once they have. */
  oauthLogin: string | null;
  /** Sign in: the account name the sign-in was stored under, which the save moves if it changed. */
  oauthAccount: string | null;
  /** Re-running on a config that already signs in: the stored sign-in is kept unless replaced. */
  oauthStored: boolean;

  /** The chosen project. `ref` is what gets written: the id once resolved. */
  project: { ref: ProjectRef; path: string; default_branch: string | null } | null;
  projectInput: string;

  refName: string;
  /** GitHub only: the workflow file name or id. Empty is every workflow. */
  workflow: string;
  /** GitHub only: one row per workflow run, or one per push (a commit group). */
  group: "run" | "commit";
  /** GitHub only, with a commit group: the workflow files every push must start. */
  expect: string[];
  sources: string[];
  watchId: string;
  watchIdEdited: boolean;
  scheduleWatch: boolean;
  preflightEnabled: boolean;
  preflightRef: string;
  /** Primary even beside a primary already in the file. Asked on review, only then. */
  primary: boolean;

  markers: string[];
  noMarker: boolean;

  notify: NotifyAnswers;
  launchAtLogin: boolean;
  liveSecs: number;

  /**
   * One-click setup: the watches "Watch N projects" chose, or null for the
   * step-by-step wizard. While set, the project, watch and deploy steps are
   * skipped and the save writes all of these at once.
   */
  quick: QuickWatch[] | null;
}

export function emptyDraft(provider: Provider = "gitlab"): Draft {
  return {
    provider,
    account: provider,
    accountEdited: false,
    instance: "hosted",
    selfManagedUrl: "",
    tokenMode: "paste",
    cliSource: null,
    secret: "",
    ownStored: false,
    ownStoredFor: null,
    envVar: "",
    commandText: "",
    oauthClientId: "",
    oauthLogin: null,
    oauthAccount: null,
    oauthStored: false,
    project: null,
    projectInput: "",
    refName: "main",
    workflow: "",
    group: "run",
    expect: [],
    sources: ["push"],
    watchId: "main",
    watchIdEdited: false,
    scheduleWatch: false,
    preflightEnabled: false,
    preflightRef: "",
    primary: false,
    markers: [],
    noMarker: false,
    notify: { deployed: true, blocking_failure: true, finished: false },
    launchAtLogin: false,
    liveSecs: defaultLiveSecs(provider),
    quick: null,
  };
}

/**
 * Switch the draft to another provider. What cannot carry over is reset
 * (the instance, a detected CLI source, a chosen project, sources outside the
 * new vocabulary, a preflight watch on GitHub, a speed still at the old
 * default); what the user typed that still means something is kept.
 */
export function switchProvider(draft: Draft, provider: Provider): void {
  if (draft.provider === provider) return;
  const previous = draft.provider;
  draft.provider = provider;
  draft.instance = "hosted";
  draft.selfManagedUrl = "";
  draft.cliSource = null;
  if (draft.tokenMode === "cli") draft.tokenMode = "paste";
  // A sign-in belongs to the provider it was made with.
  if (draft.tokenMode === "oauth") draft.tokenMode = "paste";
  draft.oauthClientId = "";
  draft.oauthLogin = null;
  draft.oauthAccount = null;
  draft.oauthStored = false;
  // A stored token belongs to the instance, and so to the provider, it was saved for.
  draft.ownStored = false;
  draft.ownStoredFor = null;
  if (!draft.accountEdited) draft.account = provider;
  draft.project = null;
  draft.projectInput = "";
  const known = new Set(sourceChoices(provider).map((c) => c.value));
  const kept = draft.sources.filter((s) => known.has(s));
  draft.sources = kept.length > 0 ? kept : ["push"];
  if (provider === "github") {
    draft.preflightEnabled = false;
    draft.preflightRef = "";
  } else {
    draft.workflow = "";
    draft.group = "run";
    draft.expect = [];
  }
  if (draft.liveSecs === defaultLiveSecs(previous)) draft.liveSecs = defaultLiveSecs(provider);
}

/** Prefill a draft from answers (re-running the wizard on an existing config). */
export function draftFromAnswers(answers: Partial<WizardAnswers>): Draft {
  const provider: Provider = answers.provider === "github" ? "github" : "gitlab";
  const draft = emptyDraft(provider);
  if (answers.base_url) {
    const hosted =
      provider === "github"
        ? /^https:\/\/api\.github\.com\/?$/i.test(answers.base_url.trim())
        : /^https:\/\/gitlab\.com\/?$/i.test(answers.base_url.trim());
    draft.instance = hosted ? "hosted" : "self-managed";
    draft.selfManagedUrl = hosted ? "" : answers.base_url;
  }
  if (answers.account) {
    draft.account = answers.account;
    draft.accountEdited = true;
  }
  const token = answers.token;
  if (token) {
    if ("env" in token) {
      draft.tokenMode = "env";
      draft.envVar = token.env;
    } else if ("command" in token) {
      draft.tokenMode = "command";
      draft.commandText = formatCommand(token.command);
    } else if ("keyring" in token) {
      draft.tokenMode = "cli";
      draft.cliSource = token;
    } else if ("oauth" in token) {
      draft.tokenMode = "oauth";
      draft.oauthStored = true;
      draft.oauthAccount = answers.account ?? null;
      if (typeof token.oauth === "object" && token.oauth !== null) draft.oauthClientId = token.oauth.client_id;
    } else {
      draft.tokenMode = "paste";
      draft.ownStored = token.own;
      draft.ownStoredFor = token.own ? baseUrlOf(draft) : null;
    }
  }
  if (answers.project !== undefined && answers.project !== null) {
    draft.projectInput = String(answers.project);
    draft.project = { ref: answers.project, path: String(answers.project), default_branch: null };
  }
  if (answers.ref_name) draft.refName = answers.ref_name;
  if (answers.sources?.length) draft.sources = [...answers.sources];
  if (provider === "github" && answers.workflow) draft.workflow = answers.workflow;
  if (provider === "github" && answers.group === "commit") {
    draft.group = "commit";
    draft.expect = [...(answers.expect ?? [])];
  }
  if (answers.watch_id) {
    draft.watchId = answers.watch_id;
    draft.watchIdEdited = true;
  }
  if (answers.schedule_watch !== undefined) draft.scheduleWatch = answers.schedule_watch;
  if (answers.preflight_ref) {
    draft.preflightEnabled = true;
    draft.preflightRef = answers.preflight_ref;
  }
  if (answers.primary) draft.primary = true;
  if (answers.deploy_markers) {
    draft.markers = [...answers.deploy_markers];
    draft.noMarker = answers.deploy_markers.length === 0;
  }
  if (answers.notify) draft.notify = { ...answers.notify };
  if (answers.launch_at_login !== undefined && answers.launch_at_login !== null) {
    draft.launchAtLogin = answers.launch_at_login;
  }
  if (answers.live_secs) draft.liveSecs = answers.live_secs;
  return draft;
}

/**
 * Keep the stored token only while the form names the instance it was saved for.
 *
 * ⛔ The shell binds an own token to its server and never sends it anywhere else,
 * so "leave empty to keep the stored token" on another instance would save an
 * account that polls nothing. Called on every instance change; coming back to
 * the original instance keeps it again. A display rule only: the core decides.
 */
export function followOwnToken(draft: Draft): void {
  if (draft.ownStoredFor === null) {
    draft.ownStored = false;
    return;
  }
  draft.ownStored = sameInstance(draft.ownStoredFor, baseUrlOf(draft));
}

/**
 * Take what the shell says the stored entry holds (`own_token_status`) as the
 * truth about it, over the file's base_url.
 *
 * ⛔ The draft first assumes the stored token belongs to the base_url in the
 * file. A file edited by hand to another host since the token was saved breaks
 * that: "leave empty to keep the stored token" then saved an account whose token
 * the core refuses. A bound entry belongs to its STORED origin; nothing stored
 * keeps nothing; a 1.x value binds to the file's base_url on first use, so the
 * file's answer stands for it.
 */
export function adoptOwnTokenStatus(draft: Draft, status: OwnTokenStatus): void {
  switch (status.kind) {
    case "none":
      draft.ownStoredFor = null;
      break;
    case "legacy":
      return;
    case "bound":
      draft.ownStoredFor = status.origin;
      break;
    case "mismatch":
      draft.ownStoredFor = status.stored;
      break;
  }
  followOwnToken(draft);
}

/** Whether two instance URLs name one origin, for the form's wording and a token's binding. */
export function sameInstance(a: string, b: string): boolean {
  try {
    return new URL(a.trim()).origin === new URL(b.trim()).origin;
  } catch {
    return false;
  }
}

export function baseUrlOf(draft: Draft): string {
  return draft.instance === "hosted"
    ? defaultBaseUrl(draft.provider)
    : draft.selfManagedUrl.trim().replace(/\/+$/, "");
}

/** The host of an instance URL, or null when it has none. */
function hostOf(url: string): string | null {
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") return null;
    // An http(s) URL always has a host (the parser refuses one without), so no `|| null`.
    return parsed.host;
  } catch {
    return null;
  }
}

/**
 * `suggest_account_name`: `gitlab` for gitlab.com, `github` for github.com,
 * else the host's first label. A GitHub API host loses one leading `api.`
 * first, or api.github.com would suggest `api`.
 */
export function suggestAccountName(baseUrl: string, provider: Provider = "gitlab"): string {
  let host = (hostOf(baseUrl) ?? "").toLowerCase();
  if (provider === "github" && host.startsWith("api.")) host = host.slice(4);
  // split() always returns at least one element, so [0] needs no fallback.
  const first = host.split(/[.:]/)[0];
  const clean = first.replace(/[^A-Za-z0-9_-]/g, "");
  return clean || provider;
}

/**
 * What a picked or resolved project is WRITTEN as: the id on GitLab (it
 * survives a rename), the `owner/repo` path on GitHub, where no endpoint takes
 * an id and the core refuses one.
 */
export function projectRefFor(provider: Provider, project: { id: number; path: string }): ProjectRef {
  return provider === "github" ? project.path : project.id;
}

/** `suggest_watch_id`: `<project>-<ref>`, lowercased, non-word runs as one `-`. */
export function suggestWatchId(projectPath: string, refName: string): string {
  // The last path segment; slice needs no fallback, unlike split().pop(), which never returned undefined here.
  const last = projectPath.slice(projectPath.lastIndexOf("/") + 1);
  return `${last}-${refName}`
    .toLowerCase()
    .replace(/[^a-z0-9_]/g, "-")
    .replace(/-+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/**
 * Split a command line into argv. Whitespace separates; single or double
 * quotes group; a backslash escapes the next character outside single quotes.
 * No expansion of any kind: the argv runs without a shell.
 */
export function parseCommand(text: string): string[] {
  const argv: string[] = [];
  let current = "";
  let inWord = false;
  let quote: '"' | "'" | null = null;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quote) {
      if (c === quote) quote = null;
      else if (c === "\\" && quote === '"' && i + 1 < text.length) current += text[++i];
      else current += c;
    } else if (c === '"' || c === "'") {
      quote = c;
      inWord = true;
    } else if (c === "\\" && i + 1 < text.length) {
      current += text[++i];
      inWord = true;
    } else if (/\s/.test(c)) {
      if (inWord) argv.push(current);
      current = "";
      inWord = false;
    } else {
      current += c;
      inWord = true;
    }
  }
  if (inWord) argv.push(current);
  return argv;
}

/** argv back to a readable line, quoting what needs it. */
export function formatCommand(argv: readonly string[]): string {
  return argv.map((arg) => (arg === "" || /[\s"'\\]/.test(arg) ? `'${arg.replace(/'/g, "'\\''")}'` : arg)).join(" ");
}

export function tokenSourceOf(draft: Draft): TokenSource {
  switch (draft.tokenMode) {
    case "oauth": {
      const clientId = draft.oauthClientId.trim();
      return clientId ? { oauth: { client_id: clientId } } : { oauth: true };
    }
    case "cli":
      return draft.cliSource ?? { own: true };
    case "env":
      return { env: draft.envVar.trim() };
    case "command":
      return { command: parseCommand(draft.commandText) };
    default:
      return { own: true };
  }
}

export function projectRefOf(draft: Draft): ProjectRef | null {
  return draft.project ? draft.project.ref : null;
}

/** The answers the draft describes. Never contains the pasted token. */
export function answersOf(draft: Draft): WizardAnswers {
  const github = draft.provider === "github";
  const workflow = draft.workflow.trim();
  return {
    // Only for GitHub: absent is gitlab in the core, so a GitLab payload is
    // exactly the one it always was.
    ...(github ? { provider: "github" as const, workflow: workflow || null } : {}),
    // A commit group follows every workflow, so it sends none; a run-mode
    // payload is exactly the one it always was.
    ...(github && draft.group === "commit"
      ? { workflow: null, group: "commit" as const, expect: draft.expect.map((e) => e.trim()).filter((e) => e) }
      : {}),
    account: draft.account.trim(),
    base_url: baseUrlOf(draft),
    token: tokenSourceOf(draft),
    project: projectRefOf(draft),
    watch_id: draft.watchId.trim(),
    ref_name: draft.refName.trim(),
    sources: [...draft.sources],
    deploy_markers: draft.noMarker ? [] : draft.markers.map((m) => m.trim()).filter((m) => m.length > 0),
    schedule_watch: draft.scheduleWatch,
    preflight_ref: draft.preflightEnabled && !github ? draft.preflightRef.trim() : null,
    // Only when asked, so a payload without the question is unchanged.
    ...(draft.primary ? { primary: true } : {}),
    notify: { ...draft.notify },
    launch_at_login: draft.launchAtLogin,
    live_secs: draft.liveSecs,
    // Only for a one-click setup, so a step-by-step payload is unchanged.
    ...(draft.quick && draft.quick.length > 0 ? { watches: draft.quick.map((w) => ({ ...w })) } : {}),
  };
}

/**
 * A one-click row's optional label, "active 3h ago", from the provider's own
 * timestamp. Empty when the row has none (or it does not parse): a label
 * only, and absent data shows nothing.
 */
export function activeLabel(row: Pick<RecentProject, "last_activity_at">, now: number): string {
  const age = relativeAge(row.last_activity_at ?? null, now);
  return age ? `active ${age} ago` : "";
}

/** Whether a one-click row can be watched: an empty repository has no branch to follow. */
export function watchable(row: Pick<RecentProject, "default_branch">): boolean {
  return !!row.default_branch;
}

/** Field → message. Empty means the step may be left. */
export type StepErrors = Record<string, string>;

const ENV_NAME = /^[A-Za-z0-9_]+$/;

/** Validate one step. `review` has nothing of its own to check. */
export function validateStep(step: StepId, draft: Draft): StepErrors {
  const errors: StepErrors = {};
  switch (step) {
    case "account": {
      const github = draft.provider === "github";
      if (!draft.account.trim()) errors.account = `The account needs a name, e.g. ${draft.provider}.`;
      if (draft.instance === "self-managed") {
        const url = draft.selfManagedUrl.trim();
        const example = github ? "https://github.example.com" : "https://gitlab.example.com";
        if (!url) errors.base_url = github
          ? `Enter your GitHub Enterprise address, e.g. ${example}.`
          : `Enter your GitLab's address, e.g. ${example}.`;
        else if (!hostOf(url)) errors.base_url = `"${url}" is not an instance URL; use e.g. ${example}.`;
      }
      switch (draft.tokenMode) {
        case "oauth":
          if (!draft.oauthLogin && !draft.oauthStored)
            errors.token = `Sign in with ${providerName(draft.provider)} first, or choose another source.`;
          break;
        case "cli":
          if (!draft.cliSource)
            errors.token = `${cliName(draft.provider)}'s token was not found for this instance; choose another source.`;
          break;
        case "paste":
          if (!draft.secret.trim() && !draft.ownStored)
            errors.token = github
              ? "Paste a personal access token (classic or fine-grained)."
              : "Paste a personal, project or group access token.";
          break;
        case "env":
          if (!draft.envVar.trim()) errors.token = "Name the environment variable that holds the token.";
          else if (findTokenPrefix(draft.envVar, draft.provider))
            errors.token = "That looks like a token itself. Paste it with the first option; here goes only a variable NAME.";
          else if (!ENV_NAME.test(draft.envVar.trim()))
            errors.token = "A variable name is letters, digits and underscores.";
          break;
        case "command": {
          const argv = parseCommand(draft.commandText);
          if (argv.length === 0 || !argv[0].trim()) errors.token = "Enter the command that prints the token.";
          else if (findTokenPrefix(draft.commandText, draft.provider))
            errors.token = "That looks like a token itself. The command must PRINT the token, not contain it.";
          break;
        }
      }
      break;
    }
    case "project":
      if (!draft.project)
        errors.project =
          draft.provider === "github"
            ? "Pick a repository, or type owner/repo or its URL and look it up."
            : "Pick a project, or type its id, path or URL and look it up.";
      break;
    case "watch": {
      if (!draft.refName.trim()) errors.ref_name = "Name the branch to watch.";
      // ⛔ Non-empty is the whole rule, as in the core and in Settings. A
      // stricter pattern here refused ids (`api.main`, `deploy prod`) that the
      // core loads, so re-running the wizard on such a file was stuck on this
      // step. `__fixtures__/validation-cases.json` holds both sides to it.
      if (!draft.watchId.trim()) errors.watch_id = "The watch needs an id.";
      if (draft.sources.length === 0)
        errors.sources =
          draft.provider === "github" ? "Choose at least one event." : "Choose at least one pipeline source.";
      if (draft.provider !== "github" && draft.preflightEnabled && !draft.preflightRef.trim())
        errors.preflight_ref = "Enter a branch pattern, e.g. pf/*, or turn preflight watching off.";
      break;
    }
    case "deploy":
      if (!draft.noMarker && draft.markers.every((m) => !m.trim()))
        errors.deploy_markers = "Pick a deploy job, or choose \u201cNo deploy marker\u201d.";
      break;
    case "preferences":
      if (!(draft.liveSecs >= 1 && draft.liveSecs <= 60))
        errors.live_secs = "The live poll interval is between 1 and 60 seconds.";
      break;
    case "review":
      break;
  }
  return errors;
}
