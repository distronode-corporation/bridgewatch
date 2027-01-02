// SPDX-FileCopyrightText: Distronode Corporation
//
// SPDX-License-Identifier: Apache-2.0

// Which pages the pane opens. Their addresses come from GitLab or GitHub with the rest of
// the snapshot, so one is opened only when it is on a server of the account its watch uses. The
// snapshot names those. The tray asks for any configured account's (src-tauri/src/links.rs).

/** The longest address a link can have in Claude Code. */
const MAX_URL = 2048;

function parsed(url: string): URL | null {
  if (!URL.canParse(url)) return null;
  const u = new URL(url);
  const isWeb = u.protocol === "https:" || u.protocol === "http:";
  // A name or password in front of the host is there to make one server look like another.
  return isWeb && u.username === "" && u.password === "" ? u : null;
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
