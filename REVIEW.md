# Review instructions

Failure in bridgewatch means the tray reports a pipeline as deployed when it did not deploy (or the reverse), or a GitLab/GitHub token is written to the config file or a log. That's always Important. These are examples, not the whole list.

- A claim about behavior needs a file and a line as evidence.
- If a bug is part of a pattern, say so, so every case gets fixed.
- When pipeline status parsing (`crates/bridgewatch-core/src/verdict/`, `crates/bridgewatch-core/src/status.rs`, `crates/bridgewatch-core/src/client/`) changes, check that a skipped or manual downstream job is never shown as deployed.
- Read SECURITY.md and SECURITY-MODEL.md before judging anything security-shaped; they state what this repo protects.
- Skip lockfiles (but flag a new package, a changed source or integrity, or an install script in one), generated code (the icons `src-tauri/icons/generate.py` writes), and findings that only repeat what a CI check already reports.
- Style and naming are a Nit. Report five of those at most.
