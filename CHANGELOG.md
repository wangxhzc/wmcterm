# Changelog

## v0.2.0 · Linux single-user platform preview

- Delivers the first formal preview for Linux x86_64, including native GPU
  terminals, managed Git Worktrees, Codex Tasks, workflow scheduling, Test
  Recipes, artifacts, candidate review and human approval.
- Ships a per-user archive and Debian package with the verified Bubblewrap
  0.13.1 runtime, the Ghostty scroll-clear fix, and dependency notices.
- Keeps SQLite schema 10 and backup format 1. Production dispatch defaults
  to off and requires an explicit user opt-in.

## v0.2.0-rc.2 · local Linux security candidate

- Backports the Ghostty scroll-clear cursor lifetime repair to the pinned VT
  source and keeps the existing Zig and Rust FFI versions.
- Packages Bubblewrap 0.13.1 from the verified upstream source. The Linux
  daemon validates the installed file and uses it for Codex and Test Recipes.
- Preserves schema 10, the dedicated account capacity limit and the
  default-off production dispatch policy.

## v0.2.0-rc.1 · local Linux release candidate

- Adds the Linux single-user orchestration platform, including managed Git
  Worktrees, Codex execution, Workflow scheduling, file artifacts, Test Recipes,
  candidate review, and human approval.
- Includes the per-user archive, Debian package, user daemon service, and
  consistent offline SQLite backup and same-host recovery.
- Adds package inventories, checksums, and dependency license declarations.
- Updates the JSON parser and bundled SQLite to RustSec-fixed versions.
- Uses SQLite schema 10 and defaults production dispatch to off.

## v0.1.1

- Established the terminal application baseline before the orchestration work.
