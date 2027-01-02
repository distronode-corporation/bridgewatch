#!/usr/bin/env python3

# SPDX-FileCopyrightText: Distronode Corporation
#
# SPDX-License-Identifier: Apache-2.0

"""Assert that bridgewatch's five version literals agree, and optionally that
they agree with a release tag.

    python3 scripts/check-version.py            # the five agree with each other
    python3 scripts/check-version.py v0.1.2     # ...and with this tag
    python3 scripts/check-version.py 0.1.2      # a bare version works too
    python3 scripts/check-version.py --self-test # prove each rule works

The version is written down five times and none is derived from another:

    Cargo.toml                 [workspace.package] version  -> both binaries AND the BUNDLE NAMES
    package.json               version                      -> the frontend (private, never published)
    packaging/npm/package.json version                      -> the `bridgewatch` package on npm
    editors/vscode/package.json version                     -> the VS Code extension (Marketplace, Open VSX)
    editors/claude-code/.claude-plugin/plugin.json version  -> the Claude Code plugin

The npm package carries the CLI binaries of the same release, so a version there that
differs from Cargo.toml would publish one release's binaries under another's number,
and npm never lets a published version be replaced. The same holds for the VS Code
extension, built from the same tag: neither the Marketplace nor Open VSX accepts a version
twice. The Claude Code plugin reads the JSON the CLI of its version writes, and people get a
new copy of it only when that number changes.

src-tauri/tauri.conf.json deliberately has NO `version`, so Tauri falls back to
the crate's, which src-tauri/Cargo.toml inherits from the workspace. Confirmed in
the source of the versions this repository pins, not assumed from the schema's
wording: tauri-cli 2.11.5 (`RustAppSettings::new`) resolves the workspace version
and hands it to tauri-bundler 2.9.4, whose `version_string()` names the .dmg,
.deb, .rpm and .AppImage and fills CFBundleShortVersionString; tauri-codegen 2.6.3
falls back to `CARGO_PKG_VERSION` for the runtime's package info; and
tauri-action v1.0.0 (`getCargoManifest`) follows `version.workspace = true` to the
same value. So this script also refuses a `version` reappearing in either Tauri
config: one there would silently take over the bundle names again.

Bundle names are the reason any of this matters: a `v0.1.1` tag on a tree that
still says `0.1.0` produces a release called 0.1.1 containing files called
`bridgewatch_0.1.0_*`. Nothing downstream objects: the build succeeds, the
upload succeeds, and the mismatch is visible only to whoever reads the asset list.

Run by the `repo` job in .github/workflows/ci.yml on every push and pull request
(no argument, so it only enforces internal agreement) and by the `guard` job in
release.yml with the tag (so a mistagged tree never reaches a build).
"""

from __future__ import annotations

import contextlib
import io
import json
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# The Tauri configs a build reads: the base file, the Linux overlay Tauri
# merges on Linux, and the overlay release.yml passes with `--config`; either
# overlay would override the base if it set a version.
TAURI_CONFIGS = (
    "src-tauri/tauri.conf.json",
    "src-tauri/tauri.linux.conf.json",
    "src-tauri/tauri.licenses.conf.json",
)


def cargo_version(root: Path) -> str:
    with (root / "Cargo.toml").open("rb") as fh:
        return tomllib.load(fh)["workspace"]["package"]["version"]


def package_json_version(root: Path, name: str) -> str:
    return json.loads((root / name).read_text(encoding="utf-8"))["version"]


def tauri_configs_with_a_version(root: Path) -> list[str]:
    return [
        name
        for name in TAURI_CONFIGS
        if "version" in json.loads((root / name).read_text(encoding="utf-8"))
    ]


def check(root: Path, tag: str | None) -> int:
    found = {
        "Cargo.toml": cargo_version(root),
        "package.json": package_json_version(root, "package.json"),
        "packaging/npm/package.json": package_json_version(root, "packaging/npm/package.json"),
        "editors/vscode/package.json": package_json_version(root, "editors/vscode/package.json"),
        "editors/claude-code/.claude-plugin/plugin.json": package_json_version(
            root, "editors/claude-code/.claude-plugin/plugin.json"
        ),
    }

    width = max(len(name) for name in found)
    for name, value in found.items():
        print(f"  {name:<{width}}  {value}")

    stray = tauri_configs_with_a_version(root)
    if stray:
        print(
            f"\nERROR: {', '.join(stray)} sets `version`. Remove it: Tauri reads the\n"
            f"       version from Cargo.toml, and a literal here overrides it in the\n"
            f"       bundle names without anything comparing the two.",
            file=sys.stderr,
        )
        return 1

    distinct = set(found.values())
    if len(distinct) != 1:
        print(
            f"\nERROR: the version literals disagree: {sorted(distinct)}",
            file=sys.stderr,
        )
        return 1

    version = distinct.pop()

    if tag is not None:
        # Accept `v0.1.2` and `0.1.2`. A tag with any other shape is a mistake
        # worth stopping on rather than normalising away: release.yml only fires
        # on `v*.*.*`, so anything else here means the caller is not the tag.
        expected = tag
        expected = expected[1:] if expected.startswith("v") else expected
        if expected != version:
            print(
                f"\nERROR: the tree says {version} but the tag says {tag}.\n"
                f"       Bump Cargo.toml, the three package.json files and plugin.json, then move the tag.",
                file=sys.stderr,
            )
            return 1
        print(f"\nversion {version} agrees with tag {tag}")
        return 0

    print(f"\nversion {version} is consistent across all five files")
    return 0


def self_test() -> int:
    """Prove each rule in `check` fires, against throwaway trees.

    Without this, nothing shows a rule still works: the real tree agrees,
    so the check would keep passing even if one file stopped being read.
    """
    agreeing = {
        "Cargo.toml": "1.2.3",
        "package.json": "1.2.3",
        "packaging/npm/package.json": "1.2.3",
        "editors/vscode/package.json": "1.2.3",
        "editors/claude-code/.claude-plugin/plugin.json": "1.2.3",
    }
    # Written out again rather than read from TAURI_CONFIGS: a config dropped
    # from that tuple would otherwise drop its case here too, and the self-test
    # would keep passing without the rule. Listed here, its case fails instead.
    tauri_configs = (
        "src-tauri/tauri.conf.json",
        "src-tauri/tauri.linux.conf.json",
        "src-tauri/tauri.licenses.conf.json",
    )
    # (name, literal overrides, Tauri configs given a version, tag, exit, output)
    cases = [
        (
            "agreeing literals pass",
            {},
            {},
            None,
            0,
            "version 1.2.3 is consistent across all five files",
        )
    ]
    for name in agreeing:
        cases.append(
            (f"{name} bumped alone fails", {name: "9.9.9"}, {}, None, 1, "disagree")
        )
    for name in tauri_configs:
        cases.append(
            (
                f"version in {name} fails",
                {},
                {name: "1.2.3"},
                None,
                1,
                f"ERROR: {name} sets `version`",
            )
        )
    cases += [
        ("matching v-prefixed tag passes", {}, {}, "v1.2.3", 0, "agrees with tag"),
        ("matching bare tag passes", {}, {}, "1.2.3", 0, "agrees with tag"),
        ("mismatched v-prefixed tag fails", {}, {}, "v9.9.9", 1, "but the tag says"),
        ("mismatched bare tag fails", {}, {}, "9.9.9", 1, "but the tag says"),
        ("double-v tag fails", {}, {}, "vv1.2.3", 1, "but the tag says"),
        ("empty tag fails", {}, {}, "", 1, "but the tag says"),
    ]

    failures = 0
    for name, overrides, tauri_versions, tag, wanted_code, wanted_text in cases:
        versions = {**agreeing, **overrides}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # A dependency's version rides along: only [workspace.package]
            # counts, so this must not be read as the workspace version.
            (root / "Cargo.toml").write_text(
                "[workspace.package]\n"
                f'version = "{versions["Cargo.toml"]}"\n\n'
                "[dependencies]\n"
                'serde = { version = "9.9.9" }\n',
                encoding="utf-8",
            )
            for literal in agreeing:
                if literal == "Cargo.toml":
                    continue
                path = root / literal
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(
                    json.dumps({"version": versions[literal]}), encoding="utf-8"
                )
            for config in tauri_configs:
                path = root / config
                path.parent.mkdir(parents=True, exist_ok=True)
                data = (
                    {"version": tauri_versions[config]}
                    if config in tauri_versions
                    else {}
                )
                path.write_text(json.dumps(data), encoding="utf-8")

            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                with contextlib.redirect_stderr(output):
                    code = check(root, tag)

        if code != wanted_code or wanted_text not in output.getvalue():
            failures += 1
            print(
                f"self-test: FAIL {name}: exit {code}, wanted {wanted_code} and "
                f"{wanted_text!r} in the output, got: {output.getvalue().strip()}",
                file=sys.stderr,
            )
        else:
            print(f"self-test: ok {name}")

    # `check` prints the versions it read to stdout, so an empty stdout shows
    # that it never ran.
    usage_cases = (["--help"], ["-h"], ["--self-test", "extra"], ["1.2.3", "extra"])
    for args in usage_cases:
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = main(["check-version.py", *args])
        name = f"{' '.join(args)} prints usage"
        if code != 2 or stdout.getvalue() or stderr.getvalue() != f"{__doc__}\n":
            failures += 1
            print(
                f"self-test: FAIL {name}: exit {code}, wanted 2 and only the usage "
                f"on stderr, got: {(stdout.getvalue() + stderr.getvalue()).strip()}",
                file=sys.stderr,
            )
        else:
            print(f"self-test: ok {name}")

    total = len(cases) + len(usage_cases)
    if failures:
        print(f"self-test: {failures} of {total} cases failed", file=sys.stderr)
        return 1
    print(f"self-test: ok ({total} cases)")
    return 0


def main(argv: list[str]) -> int:
    if argv[1:] == ["--self-test"]:
        return self_test()
    if len(argv) > 2 or (len(argv) == 2 and argv[1].startswith("-")):
        print(__doc__, file=sys.stderr)
        return 2
    return check(ROOT, argv[1] if len(argv) > 1 else None)


if __name__ == "__main__":
    sys.exit(main(sys.argv))
