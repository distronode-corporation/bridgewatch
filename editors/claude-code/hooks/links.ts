// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// Which pages the pane opens. Their addresses come from GitLab or GitHub with the rest of
// the snapshot, so one is opened only when it is on the server of an account the person
// configured: the tray's rule (src-tauri/src/links.rs).
//
// The snapshot does not say which servers those are. Until the CLI has a field for it, they
// are read from `bridgewatch config dump`. That output can hold a secret a person typed (the
// arguments of a token command, a password in a `base_url`), so only the origins leave
// `webOrigins`, and no error in here says anything about the text.

/** The longest address a link can have in Claude Code. */
const MAX_URL = 2048;

const TABLE = /^\[(.*)\]\s*$/;
/** `[accounts.work]` and `[accounts."my.work"]`, not the tables inside them. */
const ACCOUNT = /^accounts\.(?:[A-Za-z0-9_-]+|"(?:[^"\\]|\\.)*"|'[^']*')$/;
const PROVIDER = /^provider = "([a-z]+)"\s*$/;
const BASE_URL = /^base_url = "([^"\\]*)"\s*$/;

function parsed(url: string): URL | null {
  if (!URL.canParse(url)) return null;
  const u = new URL(url);
  const isWeb = u.protocol === "https:" || u.protocol === "http:";
  // A name or password in front of the host is there to make one server look like another.
  return isWeb && u.username === "" && u.password === "" ? u : null;
}

/**
 * The servers of the configured accounts, as origins (`https://gitlab.com`), out of what
 * `bridgewatch config dump` printed. A GitHub account names the server of the API; its pages
 * are on the same host without the leading `api.`. What is not understood gives nothing.
 */
export function webOrigins(dump: string): string[] {
  const origins = new Set<string>();
  let inAccount = false;
  let provider = "";
  let base = "";
  const add = (): void => {
    const u = parsed(base);
    if (u !== null) origins.add(provider === "github" ? `${u.protocol}//${u.host.replace(/^api\./, "")}` : u.origin);
    provider = "";
    base = "";
  };
  for (const line of dump.split("\n")) {
    const table = TABLE.exec(line);
    if (table !== null) {
      add();
      inAccount = ACCOUNT.test(table[1]!);
    } else if (inAccount) {
      provider = PROVIDER.exec(line)?.[1] ?? provider;
      base = BASE_URL.exec(line)?.[1] ?? base;
    }
  }
  add();
  return [...origins];
}

/** `url` as it may be opened, built again from its parts, or null: only http and https, only on one of `origins`. */
export function pageUrl(url: string | null, origins: readonly string[]): string | null {
  const u = url === null ? null : parsed(url);
  if (u === null || !origins.includes(u.origin)) return null;
  // Claude Desktop draws no link with an "@" in it.
  const href = u.href.replaceAll("@", "%40");
  return href.length > MAX_URL ? null : href;
}

/** The page of commit `sha`, in the project whose pipeline is at `page` (an address {@link pageUrl} returned). */
export function commitUrl(page: string | null, sha: string): string | null {
  if (page === null || !/^[0-9a-f]{7,64}$/.test(sha)) return null;
  const u = new URL(page);
  const gitlab = /^(.+\/-)\/pipelines\/\d+\/?$/.exec(u.pathname);
  const github = /^(\/[^/]+\/[^/]+)\/(?:actions\/runs\/\d+(?:\/attempts\/\d+)?|commit\/[0-9a-f]+\/checks)\/?$/.exec(u.pathname);
  const project = gitlab?.[1] ?? github?.[1];
  return project === undefined ? null : `${u.origin}${project}/commit/${sha}`;
}
