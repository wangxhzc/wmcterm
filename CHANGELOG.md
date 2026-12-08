# Changelog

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
