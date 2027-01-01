# Security Policy

## Reporting a vulnerability

Please report privately, not in a public issue.

- **Preferred:** GitHub's private vulnerability reporting. Open the repository's
  **Security** tab and choose **Report a vulnerability**, or go straight to
  <https://github.com/distronode-corporation/bridgewatch/security/advisories/new>.
- **Fallback:** email **opensource@distronode.com** if you cannot use GitHub.

Include what you did, what happened, and what you expected. A proof of concept is welcome
but not required. Never include a real token; if a token is part of the problem, say where
it appeared, not what it was.

Expect an acknowledgement within 2 working days, an assessment within 7 days, and for a
confirmed vulnerability a fix or a mitigation within 30 days of the report. This is a small
project with no paid bug bounty; what you get is credit for the report, if you want it.

### How a report is handled

1. **Acknowledgement** within 2 working days, in the private advisory or by email.
2. **Assessment** within 7 days, against this file and [SECURITY-MODEL.md](SECURITY-MODEL.md):
   whether it is in [scope](#scope), how bad it is, and which versions it affects. You are
   kept informed in the private advisory or by email, and told if it is not accepted and why.
3. **Fix or mitigation** within 30 days of the report, for a confirmed vulnerability: a fix
   is developed privately while the report is undisclosed, with a test that fails without it,
   and released as a new version. Only the latest release is supported (see below), so a fix
   goes into a new release rather than being backported. Where a fix needs longer, a
   mitigation (a configuration change, a workaround or guidance) is made available within the
   30 days without the vulnerability's details, and you are told when the fix will follow.
4. **Disclosure**: once the fix is released, a GitHub security advisory for this
   repository and an entry in [CHANGELOG.md](CHANGELOG.md).
5. **Credit**: the reporter is named in the advisory and in the changelog entry, unless
   they ask to stay anonymous. Say in the report how you would like to be named.

A vulnerability in a dependency that bridgewatch does not itself introduce is handled
through the dependency checks described in
[Installing bridgewatch](docs/install.md#what-guards-the-code-and-the-release-path): the
dependency is updated, or, where no fixed version exists or the advisory does not affect
bridgewatch, it is recorded in `deny.toml` and `osv-scanner.toml` with its reason. The same
process applies across the organization's projects; see its
[GOVERNANCE.md](https://github.com/distronode-corporation/.github/blob/main/GOVERNANCE.md#vulnerability-response).

## Supported versions

Only the latest release is supported. Fixes go into a new release rather than being
backported.

| Version | Supported |
| --- | --- |
| 2.4.x (current release: 2.4.0) | Yes |
| 2.3.x | No |
| 2.2.x | No |
| 2.1.x | No |
| 2.0.x | No |
| 1.3.x | No |
| 1.2.x | No |
| 1.1.x | No |
| 1.0.x | No |
| 0.x | No |

## Security model

What bridgewatch does to protect you, so a report can say which of these it breaks. The
threat model, the trust boundaries, the design principles and the weaknesses each control
counters are in [SECURITY-MODEL.md](SECURITY-MODEL.md).

### Tokens are never in the config file

- The config file records where a token comes from (a keyring item, bridgewatch's own
  keyring entry, an environment variable, or a command), never the token. A literal token
  string in `token = ...` is refused at load time, and the setup wizard refuses to write
  a file that contains anything shaped like a GitLab token, or for a GitHub account a
  GitHub token.
- In memory a token is a `Secret` whose `Debug` and `Display` print `<redacted>`. The
  request log records method, API path, status and timing, never headers.
- A token pasted into Settings or the wizard goes to the OS keyring (service
  `bridgewatch:<account>`), not to a file. From 2.0 it is stored with the server it was
  saved for (scheme, host and port) and sent to that server only: after the account's
  `base_url` changes it is not sent at all until a token is saved for the new server.
  A 1.x entry is bound to the account's server on its first use, before anything is sent.
- The HTTP client follows no redirects: a redirect from GitLab or GitHub, on an API
  request or on a sign-in request, is an error (a `304` answering bridgewatch's own
  conditional request to GitHub is not a redirect). This keeps the `PRIVATE-TOKEN` or
  `Authorization` header from travelling to whatever host a redirect names. GitHub
  paginates through a `Link` header, and a next-page link that names another host is
  refused rather than followed.
- There is one exception, and it is made by hand rather than by the HTTP client: the
  request for a job's log. GitHub's log endpoint answers `302` with a short-lived signed
  URL on its storage host, and an archived GitLab log can redirect to object storage, so
  bridgewatch follows exactly one redirect there, and only to an absolute `https` URL
  with a host and no user name in it. That second request carries no credential header
  at all (the signed URL is its own authorisation) and is marked so that a sign-in's
  token cannot be added to it. The signed URL's query string is a credential for as long
  as it lives, so the request log and the log file record only its host and path.
- Where that second request may go depends on the account's server. On gitlab.com,
  github.com and `*.ghe.com` it is a public address and nothing else. A server of your own
  may keep its logs anywhere in your network, but not at a loopback address of the computer
  bridgewatch runs on (`127.0.0.0/8` or `::1`, and `0.0.0.0/8` or `::`, which lead there
  too) and not at a link-local address (`169.254.0.0/16` or `fe80::/10`), unless the server
  in `base_url` is there too. When a name has a link-local address beside others, that one
  is left out and the others are used. The addresses of the log's name that were checked are
  the ones bridgewatch connects to. Where the server is, is what its name in `base_url` leads
  to when the log is asked for. With a proxy, the proxy looks the log's name up and
  connects, so bridgewatch checks only an address that is written as one.
- A plain `http://` `base_url` is accepted (for local and internal instances) but
  validation warns about it unless the host is loopback, because the token would cross
  the network unencrypted. HTTPS uses rustls with certificate verification and no option
  to turn it off. System and environment proxy settings are honoured.
- The opt-in crash reports (see [What bridgewatch sends where](#what-bridgewatch-sends-where))
  are the one request that does not go through bridgewatch's own transport: the Sentry SDK
  sends them. From 2.3.0, it sends them over an HTTP client that bridgewatch builds and hands
  it (2.2.0 and earlier use the SDK's default client, which honours that switch), with the
  same rustls verification, so the SDK's own `SSL_VERIFY` environment switch, which would turn
  verification off in the client the SDK builds by default, has no effect. That client is set
  up like the one every other request uses: no redirects followed, the same user agent and
  timeout, and proxies from the environment as for every other request (`HTTPS_PROXY` or
  `ALL_PROXY`, with `NO_PROXY` honoured). A report carries no token.

### Sign-in tokens (OAuth)

`token = { oauth = true }` signs in with the OAuth 2.0 device authorization grant
(RFC 8628): bridgewatch asks the provider for a short user code, you type it on the
provider's own page in your browser, and bridgewatch polls until the provider answers.
There is no client secret and no local redirect listener.

- **Which application.** On github.com the built-in application is the GitHub App
  [bridgewatch-ci](https://github.com/apps/bridgewatch-ci), owned by
  distronode-corporation, whose permissions are Actions (read and write) and Metadata
  (read). A GitHub App's user token asks for no scope: what it can reach is the
  intersection of your own access and those permissions, on the repositories where the
  App is installed. On gitlab.com the built-in application is a non-confidential OAuth
  application, and bridgewatch asks it for `read_api`, or for `api` only on an account
  with `actions = true` (GitLab has no narrower scope that can retry or play a job).
  `oauth = { client_id = "..." }` names your own application instead, which is the only
  way to sign in to GitHub Enterprise Server or a self-managed GitLab.
- **Where the requests go.** GitHub's endpoints are on the web host, never the API host:
  `https://github.com/login/device/code` and `/login/oauth/access_token`, or the same
  paths on a GitHub Enterprise Server. GitLab's are `<base_url>/oauth/authorize_device`
  and `<base_url>/oauth/token`. A device-code answer whose verification page is on any
  other host is refused rather than opened.
- **Where the tokens live.** The access token, the refresh token, their expiry times,
  the granted scopes, the client id and the instance they were issued by are one JSON
  document in the OS credential store (the macOS keychain, or the Secret Service on
  Linux), service `bridgewatch:oauth:<account>`, user `oauth`. The config file says only
  `token = { oauth = true }`. A stored set whose instance differs from the account's
  `base_url` is ignored, so a sign-in is never sent to another host.
- **Refresh.** A token is refreshed when it expires within five minutes, and once after
  a `401` on a token more than a minute old. GitLab rotates the refresh token on every
  refresh, so the new pair is written to the credential store, in one call, before it is
  used. A refresh the provider refuses is not retried: the account reports that you must
  sign in again.
- **Sign out** deletes the credential store item. It does not revoke the grant at the
  provider; revoke it there (GitHub: Settings, Applications; GitLab: Preferences,
  Applications) if you want the tokens dead rather than forgotten.
- No access token, refresh token or device code reaches a log line, an error message or
  a `Debug` rendering; the OAuth requests are logged by path only. The user code is shown
  to you and is never logged.

### Writes are opt in: `actions = true`

bridgewatch reads by default. Only an account with `actions = true` can send the two
writes it knows: GitHub's `POST /repos/{owner}/{repo}/actions/jobs/{id}/rerun`, and
GitLab's `POST /projects/{id}/jobs/{id}/retry` and `/play`. With `actions` off (the
default) the client refuses before a request is built, whatever asks: the popover, the
CLI or a script in the web view. Turning `actions` on from the GUI is one of the changes
that need confirmation (next section). The popover asks before each write, naming the
job, the project and the pipeline, and every write is logged at `info` with the account,
project, job id, action and outcome, never the token. A GitLab sign-in made with
`read_api` is refused before a write is sent. Note that the bridgewatch-ci GitHub App
holds Actions write, so for a GitHub sign-in the gate is `actions`, not the token.

### The log file

The GUI writes a daily log file, because a tray app started from Finder, the Dock or a
login item has nowhere else to log: `~/Library/Logs/bridgewatch/` on macOS, and
`$XDG_STATE_HOME/bridgewatch/` (by default `~/.local/state/bridgewatch/`) on Linux,
named `bridgewatch.<date>.log`, seven days kept. The CLI logs to stderr only. The level
is `[log].level` (by default `info`) for bridgewatch's own crates and `warn` for everything
else, unless `RUST_LOG` is set; until a configuration has loaded it is `warn`.

Nothing is redacted on the way into the file, because nothing secret is put in a log
event in the first place: tokens are `Secret` values that print `<redacted>`, requests
are logged as method, path, status and timing without headers or bodies, and a signed
log URL as host and path only. What the file does hold, at `info` and `debug`, is
account names, hosts, project ids or paths, branch names, job names and ids, and API
paths. The file is created with your default file mode; read it before attaching it to
an issue.

### A command token source needs confirmation

`token = { command = [...] }` runs a program named in a plain text file, with your
permissions, every time a token is needed. When the GUI (Settings, "Edit as text" or the
wizard) would write a new or changed command source, the Rust side writes nothing and
answers with a description of the change in its own words; the write happens only when
the same text comes back with that confirmation's id. The same check covers a change that
would send an existing credential to a new host: a new `base_url` for an account that
has a token, or a keyring or environment source on a host no account used before.

The command runs without a shell (the argument vector is passed as is), with stdin
closed, a 10 second timeout and a bounded read of its output; only the first line of
stdout is used.

This guards against a script in the web view making the change in one call. It does not
defend against a web view that is already fully compromised, which could read the id and
send it back; that would need a native dialog. Edits you make in your own editor are not
checked: the file is yours.

### Links open only to your configured hosts

Every URL the app opens, from the popover or the tray menu, goes through one function in
the Rust shell. It opens only `http` and `https` URLs whose scheme, host and port match a
configured account's `base_url`, or for a GitHub account its web host (`github.com` for
`api.github.com`, the server itself for GitHub Enterprise Server), and refuses everything
else, including look-alike hosts, other ports, `file:` and `javascript:` URLs. The URLs
come from the provider's API, so this is the boundary against a hostile or compromised
instance.

### The web views have almost no capabilities

The Tauri capability file grants the popover, Settings and wizard windows
`core:event:default` and nothing else. The opener, notification, positioner, autostart and
global-shortcut plugins are driven from Rust only. Commands that write the config file validate and gate
the write in Rust, and the file is written by compare-and-swap. `[ui].theme_css` is read
by the Rust side only when the path ends in `.css`, up to 256 KiB. The content security
policy allows scripts from the app itself only.

### The Rhai verdict sandbox

`[verdict].script` runs user-supplied [Rhai](https://rhai.rs). The module resolver is
disabled so `import` cannot read a file, `eval` is disabled, and operations, call depth,
expression depth, string, array and map sizes are capped. A script can be up to 256 KiB
long. It receives the pipeline view (no token, no HTTP client) and returns a state name.

### Fixtures carry no personal data

Recorded test fixtures are put through an allow-list of the fields the engine reads, and
a test checks every committed fixture against it, because a raw GitLab payload carries
names, email addresses, commit messages and runner details. Recording from a GitHub
account is refused until GitHub payloads have an allow-list of their own.

## Scope

In scope, in rough order of damage:

- A token reaching the config file, a log line, the request log, a notification, an
  error message shown in the popover, or the output of any CLI subcommand (including
  `config dump` and `check --json`).
- A token being sent to a host other than its account's `base_url`.
- A keyring lookup matching a different item than the one configured.
- A command source running, or a credential moving to a new host, without the
  confirmation above, through any IPC path.
- Argument or shell injection into the command source, or its output leaking anywhere.
- The link opener opening a URL outside the rule above.
- A Rhai script escaping the sandbox, or reaching the token or the network.
- A notification template evaluating anything beyond the values it is handed.
- TLS verification being skippable, or the config file or keyring entry being created
  with permissive modes.
- A sign-in's access token, refresh token or device code reaching a log line, an error
  message or any file; a stored sign-in being sent to a host other than the one that
  issued it; a verification page on another host being opened.
- The log redirect being followed with a credential attached, to a non-`https` URL, to an
  address that is refused above, more than once, or its signed query string reaching the
  request log or the log file.
- A retry or play being sent from an account without `actions = true`, or without the
  confirmation the popover asks for.
- Anything secret in the log file, or the file being written somewhere other than the
  directory above.

Out of scope:

- The OS keyring's own security model, and the fact that an item readable by your user
  is readable by anything running as your user.
- A user deliberately configuring a destructive command; the confirmation exists so that
  is a decision rather than an accident.
- Anything that needs an attacker who can already write your config file or read your
  keyring.
- Load on your own GitLab or GitHub account from a very short poll interval.

## What bridgewatch sends where

- To the API of each configured account's `base_url`: authenticated `GET` requests
  (pipelines, jobs, bridges and workflow runs, a job's log on request, and who the token
  belongs to when the wizard tests a connection or a sign-in completes).
- To the same API, and only from an account with `actions = true`: the retry and play
  `POST` requests above, one per confirmed click or CLI command.
- For a job's log: one unauthenticated `GET` to the `https` URL the provider redirected
  to (GitHub's storage host, or GitLab's object storage), as described above.
- For a sign-in, and only for an account with `token = { oauth = ... }`: form `POST`
  requests to the provider's device-code and token endpoints, on github.com, the GitHub
  Enterprise Server host, or the GitLab instance.
- Crash reports, only if you allow them (`[ui].send_crash_reports = true`; the app asks
  once, with Don't send as the default): after a crash, one report to Distronode's Sentry
  organisation in the European Union (de.sentry.io), with no user name, IP address or host
  name in it and home-folder names removed from paths. Only the release builds made by this
  repository's workflows carry the reporting address; a build you compile yourself never
  sends one. There is no other telemetry and no update check.
- Your default browser, for links that pass the rule above, including a sign-in's
  verification page and the page that installs the bridgewatch-ci App on an
  organisation.
- Local programs: `security` (macOS) or `secret-tool` (Linux) to read a keyring item
  with an empty user name, and the program of a `command` token source, if you configure
  one.
