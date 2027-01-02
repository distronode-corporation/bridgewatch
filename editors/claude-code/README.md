# Bridgewatch for Claude Code

Did your push deploy? `/bridgewatch` opens a pane beside your conversation with one line per
watch: the branch, the commit, how long ago, what started it, and the verdict the
[`bridgewatch`](https://github.com/distronode-corporation/bridgewatch) command-line tool
reached. The same command closes it.

- **Running, failed, deployed, or green without a deploy.** When another pipeline of the watch
  had a deploy and the newest passed without one, it reads "passed, but nothing was deployed"
  and names the one that had it. When none of them had one, it reads "passed, no deploy seen":
  the watch may never deploy, or its deploys may have been missing for a while.
- **Why it failed.** A failed watch opens by itself to its failed jobs, each with its first
  failing line, and its bridges. Open a job to read the lines of its log from there on.
- **Links** open the pipeline, the job or the commit in your browser.
- **It stays current.** The pane follows `bridgewatch watch`, which runs only while the pane is
  open.
- **It only reads.** No retry, no play, no cancel. It takes no notification from the app, a
  terminal or VS Code either: what the pane shows, they still announce. Only a sign-in that is
  renewed on the way is saved ([How it works](#how-it-works)).

Move with Tab and the arrow keys, and open and close a line with Enter, or click it. In the
terminal, Escape takes you back to the prompt while the pane stays, and Ctrl+X, then Tab, into the
pane again.

## Requirements

- macOS or Linux.
- Claude Code 2.1.358 or newer (the version it is tested with), in the terminal or in the
  desktop app.
- The `bridgewatch` CLI of the same version, on your `PATH` or where its installers put it
  ([Install](https://github.com/distronode-corporation/bridgewatch#install); the quickest is
  `npm install -g bridgewatch`), with a configured watch and a signed-in account
  ([quick start](https://github.com/distronode-corporation/bridgewatch#quick-start)).

When the CLI, its configuration or a sign-in is missing, or the CLI is too old, the pane says
which, and the command that helps.

## Try it

The plugin is not in a marketplace yet. From a checkout of this repository:

```
claude --plugin-dir editors/claude-code
```

Then type `/bridgewatch`.

## How it works

- The pane runs the CLI you have, without a shell and from your home directory, and shows what
  it says. It uses the CLI's own configuration and sign-in, and holds no token.
- It runs three commands of the CLI, and each only reads: `bridgewatch watch --json --read-only`
  while the pane is open, `bridgewatch log <job> --json` when you open a failed job, and
  `bridgewatch config dump` at each start (see below). A link goes to your system's `open` or
  `xdg-open`, and `uname -s` says which of them it is.
- **Nothing is written down,** with one exception. With `--read-only` the CLI uses the deploy times
  it has and adds none, and keeps no record of what it saw. The other programs announce from that
  record, so a deploy you watched here is still news there. The exception is the CLI's own: when a
  sign-in runs out while it reads, it is renewed and the new one is saved where the old one was,
  because the old one may not work any more.
- **Nothing reaches your conversation.** Branch names, job names, commit titles and logs are
  written by other people, so they are shown in the pane and nowhere else, as plain text:
  escape sequences, control characters and characters nobody sees are taken out.
- **A job's log can hold secrets.** The pane shows up to eight lines of it, taken from the last
  200. Tokens in the known GitLab and GitHub formats are taken out, as is what follows
  `Bearer`, `PRIVATE-TOKEN` and `token=`; anything else a job prints is shown as it is. Those
  lines are kept in memory until the pane closes, and written nowhere.
- **A link is opened only on a server you configured,** over http or https. To know which those
  are, the plugin reads `bridgewatch config dump` and keeps the addresses of the servers from
  it and nothing else, because a configuration can hold secrets too. This is for now: once the
  CLI names the servers in what `watch --json` prints, the plugin no longer reads the
  configuration.
- The `watch` process ends when the pane closes and when the session ends, and at its next poll
  when Claude Code is gone without having ended it. When it stops by itself it is started again,
  later each time, and the last verdicts stay on the screen under a message that says so. After
  "Try again", and when an update cannot be read, no older verdict is shown.

## Limits

- Over SSH, and where no browser can be started, a link is copied instead. Over SSH the link is
  also shown as one that your terminal can open.
- "Passed, but nothing was deployed" needs another pipeline with a deploy among the ones the
  watch shows. Without one the pane cannot tell a watch that never deploys from one whose
  deploys are missing, so it says "no deploy seen". It will say "nothing to deploy" once the CLI
  tells it which watches deploy.
- Open merge and pull requests are not in the pane yet.

## Develop

`hooks/` is the plugin and `tests/` its tests. `shared/` is what it has in common with the
[VS Code extension](https://github.com/distronode-corporation/bridgewatch/tree/main/editors/vscode),
which links to the files here. From this directory:

```
claude plugin test .
claude plugin validate --strict .
```

Loading the plugin once (`claude --plugin-dir .`, or either command above) writes Claude Code's
types to `.claude-plugin/types/`, which `tsconfig.json` uses.

## More

- [Bridgewatch on GitHub](https://github.com/distronode-corporation/bridgewatch)
- [Icon states and verdict rules](https://github.com/distronode-corporation/bridgewatch/blob/main/docs/verdicts.md)
- [Issues](https://github.com/distronode-corporation/bridgewatch/issues)

Apache-2.0. Bridgewatch is made by Distronode Corporation.
