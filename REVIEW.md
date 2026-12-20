# Review instructions

Failure in bridgewatch means the tray reports a pipeline as deployed when it did not deploy (or the reverse), or a GitLab/GitHub token is written to the config file or a log. That's always Important.

- A claim about behavior needs a file and a line as evidence.
- If a bug is part of a pattern, say so, so every case gets fixed.
- When pipeline status parsing (`crates/bridgewatch-core/src/verdict/`) changes, check that a skipped or manual downstream job is never shown as deployed.
- Read SECURITY.md before judging anything security-shaped; it states what this repo protects.
- Skip lockfiles, generated code (the icons `src-tauri/icons/generate.py` writes), and anything CI already checks.
- Style and naming are a Nit. Report five of those at most.
