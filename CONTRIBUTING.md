# Contributing to bridgewatch

New here? Issues labelled [good first issue](https://github.com/distronode-corporation/bridgewatch/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22good%20first%20issue%22) are small, well scoped and need no access beyond this repository.
Issues labelled [help wanted](https://github.com/distronode-corporation/bridgewatch/issues?q=is%3Aissue%20is%3Aopen%20label%3A%22help%20wanted%22)
are bigger but well defined. Comment on an issue before you start, so two people do not do the
same work; a maintainer will assign it to you.

## What to expect

A maintainer gives a first reply to a new issue or pull request within 5 calendar days, and
reviews a pull request again within 5 calendar days of each push that answers the review. Our
target for both is 2 business days. If you have heard nothing after 5 days, a comment on the
thread is welcome. Security reports follow the separate times in [SECURITY.md](SECURITY.md).


## Layout

```
crates/bridgewatch-core/   Rust library: config parsing and editing, token resolution, the
                           GitLab and GitHub clients, the pipeline walk (and GitHub's
                           commit group), the verdict rules, the poller,
                           notifications and the setup wizard's logic. No Tauri dependency,
                           so it compiles and tests without a GUI toolchain.
crates/bridgewatch-cli/    The `bridgewatch` command-line binary, over the core.
src-tauri/                 The Tauri 2 shell (crate `bridgewatch-app`): tray, windows,
                           the IPC commands and the checks behind them, config file I/O.
src/                       Svelte 5 + TypeScript frontend: popover, job view, Settings,
                           setup wizard. UI components are vendored shadcn-svelte under
                           src/lib/components/ui/, themed in src/lib/theme/.
editors/vscode/            The VS Code extension (TypeScript): wraps the CLI's `watch`,
                           `wait` and `log --json`; its own package.json, tests against
                           a fake CLI in test/fixtures/, and an esbuild bundle.
editors/claude-code/       The Claude Code plugin. Its shared/ holds what both read of the
                           CLI: the snapshot, the event lines, the problems and the
                           words. A plugin can load only files in its own directory, so
                           they live there, and editors/vscode/src/ links to them
                           (symbolic links: keep them as links). On Windows, where the
                           extension does not run either, git may check a link out as a
                           text file: work on it in WSL, or with `core.symlinks` on.
examples/                  The shipped example configs: distronode.toml (GitLab) and
                           github.toml (GitHub).
scripts/                   record-fixture.sh, check-version.py, check-coverage.py and
                           third-party-licenses-npm.mjs.
tools/real-device/         The release checks on real devices (CHECKS.md) and the Linux
                           harness that runs the real app on a private X display with a
                           throwaway keyring (see its README.md).
about.hbs, about.toml      The cargo-about template and config for the Rust half of
                           the third-party licence texts the release bundles.
LICENSES/, REUSE.toml      This repository's own licence texts and the REUSE metadata for
                           files without an SPDX header (`reuse lint` checks both).
```

## Setup

You need Rust 1.92 or newer (via [rustup](https://rustup.rs); `rust-toolchain.toml` pins
the stable channel), Node.js 24, and the platform packages listed in
[docs/building.md](docs/building.md): the Xcode Command Line Tools on macOS, the WebKitGTK
4.1 and libayatana-appindicator3 development packages (and the rest of that list) on
Ubuntu.

```
npm ci
npm run tauri dev                                   # the GUI, with frontend hot reload
cargo run -p bridgewatch-cli -- check --json         # the CLI against your own config
```

To try the verdict engine with no token and no network, answer from a recorded fixture:

```
cargo run -p bridgewatch-cli -- -c examples/distronode.toml check \
  --fixture crates/bridgewatch-core/tests/fixtures/ca41ab28-deployed-with-failure
```

## The inner loop

```
cargo test -p bridgewatch-core
```

It has no network access, needs no token and runs against recorded fixtures and
scripted responses, which is what makes it usable as a save-and-run loop. If a change
makes this suite need a live GitLab or GitHub, the change is in the wrong place: HTTP is behind the `Transport` trait and
the tests supply their own. Tests never read a real keyring either; token code is
tested through the `TokenProvider` trait with a fake.

For the frontend, `npx vitest run <file>` runs one test file.

## The whole local gate

This is what CI's `rust`, `repo` and `frontend` jobs run:

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo check -p bridgewatch-app --locked
python3 scripts/check-version.py            # Cargo.toml, the three package.json and plugin.json agree; tauri.conf.json sets no version 
python3 scripts/check-version.py --self-test  # the version check refuses what it should
python3 src-tauri/icons/generate.py --check # tray icons match the generator
npm run typecheck                           # tsc
npm run check                               # svelte-check, failing on warnings
npx vitest run --coverage                   # frontend tests and their coverage floors
npm run build                               # vite build (compiles Tailwind)
```

CI's `vscode` job runs the extension's gate, from `editors/vscode/`:

```
npm ci --ignore-scripts
npm run typecheck                           # tsc over src/ and test/
npx vitest run --coverage                   # tests against the fake CLI; 100% floors
(cd ../../.github/publish && npm ci --ignore-scripts)
npm run package                             # esbuild bundle, then vsce package
version="$(node -p 'require("./package.json").version')"
node scripts/check-vsix.mjs "bridgewatch-${version}.vsix" "$version"   # the exact file list
```

The Claude Code plugin has its gate in two places. CI's `claude-code-plugin` job runs, with the
Claude Code of `.github/claude-code/package-lock.json` (no sign-in is needed), what this runs from
`editors/claude-code/` with yours:

```
claude plugin test .                        # every test, in Claude Code's own test kit
claude plugin validate --strict .           # the manifest, and tsc over hooks/, shared/ and tests/
```

And the `vscode` job runs, from `editors/vscode/`, which has the packages the plugin's directory
does not:

```
npx vitest run --config vitest.claude-code.config.mts --coverage   # the files that need no Claude Code; 100% floors
```

CI additionally runs `cargo check` at the declared minimum Rust version (the `msrv`
job) and, on macOS, for `x86_64-apple-darwin`. Clippy is `-D warnings`, so a warning is a
failure. There is no formatting bot; run `cargo fmt --all` yourself. Installers are
built by CI only on request (`workflow_dispatch` with `build_installers`) and by the
release workflow.

## Adding a config key

Every config key has a Settings control and every control a key. Two tests hold that:
`src-tauri/tests/schema_parity.rs` fails when the committed
`src/lib/config.schema.json` no longer matches the core's schema, and
`src/lib/settings/registry.test.ts` fails when a schema path has no control or a control
names no path.

1. Add the field to `crates/bridgewatch-core/src/config/schema.rs`, with a serde default
   and a doc comment (it becomes the schema description).
2. Regenerate the schema:
   `cargo run -p bridgewatch-cli -- config schema > src/lib/config.schema.json`.
3. Add the control to `src/lib/settings/registry.ts`.
4. Add it to `examples/distronode.toml` with a comment saying what it is for, or to
   `examples/github.toml` if it is GitHub-only. Some core tests edit those files and
   check that their comments survive verbatim, so change an existing comment there only
   together with those tests.
5. Document it in the configuration reference, [docs/configuration.md](docs/configuration.md#reference).

## Fixtures

The verdict rules are tested against real GitLab pipelines, not hand-written ones. A
hand-written fixture encodes what you believe GitLab returns, which is the belief under
test. Two ways to record one:

```
bridgewatch fixture record <pipeline-id> --out crates/bridgewatch-core/tests/fixtures/<name> \
  [--project <id|path>] [--list]
scripts/record-fixture.sh <pipeline-id> <name> <project> [--list]
```

The CLI walks the pipeline through bridgewatch's own client and your config's account and
token. The script does the same walk with `glab api`, so an authenticated glab (plus `jq`
and cargo) is all it needs; `<project>` may be an id or a URL-encoded path. Both write the
parent pipeline, its jobs, its bridges and every child pipeline's jobs.

**Recordings are filtered through an allow-list before they are written.** A raw GitLab
payload carries committers' names and email addresses, commit messages, the pushing
user's profile and runner details; fixtures are committed to a public repository, so
only the fields the engine reads are kept (`PIPELINE_KEYS` and `JOB_KEYS` in
`crates/bridgewatch-core/src/client/fixture.rs`, the one copy of the list). The script
writes the raw responses to a temp directory, runs `bridgewatch fixture scrub` on it
(through `cargo run`), and only then moves the files into place. The
`fixtures_contain_no_personal_data` test checks every committed fixture against the list.
`bridgewatch fixture scrub <dir>...` re-applies it in place and `--check` reports without
writing; each `<dir>` is one fixture directory (its subdirectories are not read), and a
directory with no recorded files in it is refused with exit 64.

**GitHub has no recorder yet.** `bridgewatch fixture record` refuses a github account
(exit 64), because a run payload carries author and committer names and email addresses,
the commit message, the actor and runner names, and no allow-list covers those keys yet.
The GitHub client's tests (`crates/bridgewatch-core/tests/github.rs` and
`github_group.rs`) run over a scripted transport with hand-built bodies that hold only the
keys the client decodes, with invented values, and say so where they stand in for a case
no live sample exists for.

What the allow-list keeps is still revealing: job names, stage names, branch names,
commit SHAs, pipeline ids and timestamps. Job names can name components, regions and
vendors. If those are not something you would publish, do not commit the fixture.

Each fixture has a `fixture.json` whose `source` says where it came from (a pipeline, or
what it was synthesised from and why) and an `expected.json` with the verdict. Add the
test that reads a fixture in the same commit, and say in the commit message what the
pipeline actually did. A fixture with no stated expected verdict is a snapshot, not a
test.

## Style

Contributions follow these style guides. CI enforces every check named below, so a pull
request that fails one does not merge:

- **Rust** follows the [Rust Style Guide](https://doc.rust-lang.org/style-guide/) as `rustfmt`
  implements it, with the settings in `rustfmt.toml` (edition 2024, lines up to 100 columns,
  field init shorthand), checked by `cargo fmt --all --check`. On top of that, Clippy's
  default lints apply with every warning an error (`cargo clippy --workspace --all-targets
  -- -D warnings`), and so does every compiler warning. An exception is an `#[allow(...)]`
  on the item it covers, so it can be reviewed where it is. Today there is one Clippy
  exception (`too_many_arguments` in `crates/bridgewatch-cli/src/auth.rs`); the rest are
  `dead_code` allows on platform-specific items and in test code, one of them module-wide
  (`crates/bridgewatch-core/tests/support/mod.rs`). The roots of the three
  crates (core, CLI and app) are `#![forbid(unsafe_code)]`, and there is no `unsafe` code
  in the repository.
- **TypeScript and Svelte** are checked by `tsc` in `strict` mode with `noUnusedLocals`,
  `noUnusedParameters` and `noFallthroughCasesInSwitch` (`tsconfig.json`), and by
  `svelte-check --fail-on-warnings`, which includes the Svelte compiler's accessibility
  warnings. No formatter is enforced for them; follow the layout of the surrounding code.
- **`.editorconfig`** sets UTF-8, LF line endings, a final newline and spaces, four for
  Rust and two for TypeScript, Svelte and the config formats. CI does not check it, and
  not every file follows it: the vendored shadcn-svelte components under
  `src/lib/components/ui/`, `components.json` and `src-tauri/Info.plist` use tabs, as
  their generators wrote them. New code follows it; editors that read `.editorconfig`
  apply it as you type.

CI's `rust` and `frontend` jobs run the checks.

## Tests

A pull request that adds or changes functionality adds tests for it to the automated
suite, and a bug fix adds a test that fails without the fix: `cargo test` for Rust, vitest
for the frontend. A change in behaviour comes with a test that fails without it.

Coverage is measured in CI, and floors only go up:

- Rust: line coverage per workspace crate, measured with
  [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) in the `coverage` job and
  held to the floors in `coverage-floors.toml` by `scripts/check-coverage.py`. The
  `coverage` job runs on every pull request but is not yet a required check, so the
  reviewer checks that it is green.
- Frontend: `npx vitest run --coverage` fails under the floors in `vitest.config.ts`
  (statements, branches, functions and lines over every file under `src/`).
- VS Code extension: `npx vitest run --coverage` in `editors/vscode/` fails under 100% on
  all four over `editors/vscode/src/` (`editors/vscode/vitest.config.mts`). Its tests run a
  fake CLI script (`test/fixtures/fake-bridgewatch.mjs`) that replays output recorded from
  the real CLI, rather than mocking the process.
- Claude Code plugin: `npx vitest run --config vitest.claude-code.config.mts --coverage` in
  `editors/vscode/` fails under 100% on all four over `editors/claude-code/hooks/*.ts`.
  `hooks/register.tsx`, the part that only runs inside Claude Code, is not measured: its tests
  run under `claude plugin test`, which reports no coverage. `shared/` counts with the VS Code
  extension.

The last measured numbers, per crate and in total, with the command and the date, are in
[docs/coverage.md](docs/coverage.md).

There is no exclusion list. The one thing the frontend report leaves out is a node the Svelte
compiler writes, not one in the source: the `?? ''` around each template `{expression}`, whose
right side runs only when a typed value is null (`vitest.svelte-generated.ts`;
`src/lib/svelte-generated.test.ts` proves it matches no hand-written node). A change that raises coverage raises the floor in the same pull
request; lowering one needs a reason stated in review. That is a review rule: no tool
compares a floor with its previous value.

## Dependencies

Rust dependencies are locked in `Cargo.lock` and the frontend's, the VS Code extension's, the
npm publisher's and CI's Claude Code in their `package-lock.json` files (CI builds with `--locked` and `npm ci`).
Dependabot proposes Cargo, npm and GitHub Actions updates weekly, once a release is 7 days old (a
security update skips that wait once a fixed version exists). On every pull request cargo-deny
checks advisories, licences and sources against `deny.toml`, and GitHub's dependency review runs;
`audit.yml` also runs `npm audit`. Choosing, pinning and tracking a dependency follows the
organization's
[dependency policy](https://github.com/distronode-corporation/.github/blob/main/GOVERNANCE.md#dependencies).

## Commits and pull requests

Conventional Commits are not required. What is required is that the message says **why**,
not just what. The diff already says what. A good message names the thing that was
wrong, the evidence, and what would have caught it.

Pull requests run `.github/workflows/ci.yml`, and every job of it that runs must be green.
The `main` ruleset requires eleven checks to pass before a merge: nine of those jobs (the three
`rust` legs, `msrv`, `repo`, `frontend`, `cargo-deny`, `zizmor` and `dependency-review`),
`review-threads` and `dco`, each from its own workflow. The other `ci.yml` jobs (`coverage`, `repeatable`,
the three `cli` legs, `npm-rehearsal`, `vscode`, `claude-code-plugin` and the four `launcher` legs) run on every pull request
but are not required checks yet, so the reviewer checks them. Docs change in the same pull request as
the behaviour they describe (see [Docs](#docs)).

By contributing you agree that your contribution is licensed under the Apache License 2.0, as
section 5 of the licence provides. There is no CLA.

Every commit carries a [Developer Certificate of Origin](https://developercertificate.org/)
sign-off: a `Signed-off-by:` line that matches the commit author's name and email exactly,
apart from letter case. A plain `git commit -s` writes one from your git `user.name` and
`user.email`, so it matches when those are the author's; when they differ, the `dco` check
fails. A commit someone else wrote needs their sign-off, not yours. It certifies that you wrote
the change, or otherwise have the right to submit it under the project's licence. The `dco`
check fails a pull request with a commit that lacks one; to fix your own commits, set
`user.name` and `user.email` to yours and run
`git commit --amend --no-edit --allow-empty -s --reset-author` for the last commit, when it is
the only one without a sign-off, or, when every commit on the branch is yours and none is a
merge, fix them all, where `<base>` is the base commit the failed check prints: run
`git fetch https://github.com/distronode-corporation/bridgewatch.git <base>` (with
`--unshallow` after `fetch` if your clone is shallow), then
`git rebase --reapply-cherry-picks --empty=keep --exec 'git commit --amend --no-edit --allow-empty -s --reset-author' <base>`
(it keeps a commit even when its patch is already upstream, resets the author of every commit
it replays, and drops merge commits with any change made inside one), then
`git push --force-with-lease`. Dependabot's commits in its own
pull requests are exempt, and so is a merge commit that only joins its parents, as GitHub's
"Update branch" makes. The organization's
[CONTRIBUTING.md](https://github.com/distronode-corporation/.github/blob/main/CONTRIBUTING.md#sign-off-developer-certificate-of-origin)
has the details.

How a change is reviewed and accepted, who holds which role, and how a release is made is
in [GOVERNANCE.md](GOVERNANCE.md).

## Docs

Every claim in the README, in the documents at the repository root (ARCHITECTURE.md,
SECURITY.md, SECURITY-MODEL.md, GOVERNANCE.md, ROADMAP.md) and in `docs/` must be checkable
in the code. If you change
behaviour they describe (a default, a rule, a CLI flag, an exit code), change the page
that describes it in the same pull request. The README is the project's homepage; the
reference lives in `docs/`, one page per topic. The exit-code table in
[docs/cli.md](docs/cli.md#exit-codes) is copied from `bridgewatch --help`, which is
generated from the constants in `crates/bridgewatch-cli/src/main.rs`.

## Questions and bugs

Questions, setup help and ideas go to
[Discussions](https://github.com/distronode-corporation/bridgewatch/discussions), not
Issues; see [.github/SUPPORT.md](.github/SUPPORT.md).

For a bug, open an issue with the output of `bridgewatch check --json` (it contains no token) and,
for a verdict disagreement, the pipeline id. A pipeline id is usually enough to record a
fixture and turn the report into a test; say if the project is private.

For anything security-relevant, do not open an issue. See [SECURITY.md](SECURITY.md).

## Tray and app icons

The tray PNGs and the app icon are generated, and CI checks that the committed files
match the generator (stdlib Python only). Regeneration is two steps:

```
python3 src-tauri/icons/generate.py
npx tauri icon src-tauri/icons/icon-source.png
```

The 1024px master is `icon-source.png`, not `icon.png`: `tauri icon` overwrites
`icons/icon.png` with a 512px copy of whatever it was given, so a master under that name
would be destroyed by the command that consumes it.
