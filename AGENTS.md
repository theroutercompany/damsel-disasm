# Agent instructions

This file is the single source. `CLAUDE.md` imports it.

## Change process

Three rules apply to every change:

1. Nobody modifies `origin/main` directly.
2. Everything that lands on `origin/main` goes through a pull request.
3. Each pull request has an issue that describes the motivation and the context.

Follow these steps in order:

1. Write the issue first. Use the "Change" issue template. Fill in Motivation, Context, Scope, and Acceptance.
2. Run `git fetch origin`. Create one branch from `origin/main` for that issue.
3. Never commit on `main`. Never push to `refs/heads/main`.
4. Sign every commit. Configure commit signing before you commit. Never bypass signing (no `--no-gpg-sign`, no `commit.gpgsign=false`). If signing fails, stop and ask the owner.
5. Push the branch and open a pull request. The PR body must contain `Closes #N`, where N is the issue from step 1. The CI check `pr-issue-link` fails without it.
6. Do not merge a pull request unless the owner has authorised you to merge. With that authorisation, merge only when CI is green on the PR head and an independent review of the diff has passed, and merge through the pull request. Without it, the owner lands the change.
The tracked hook `hooks/pre-push` rejects local pushes to `main`. Install it with `cp hooks/pre-push .git/hooks/pre-push && chmod 755 .git/hooks/pre-push`.

## Build environment

- If `cargo` is not on `PATH`, add the rustup toolchain `bin` directory to `PATH` before you build.
- The build-output paths `target`, `damsel-app/.build`, and `dist/native` can be symlinks to another disk on a developer machine. Never replace such a link with a directory. If a build fails on a dangling link, mount the disk.

## Product scope

`damsel` analyzes Mach-O (including dyld shared caches) and ELF64 on arm64, arm64e, and x86_64. PE/COFF and 32-bit ELF are out of scope. See `docs/adr/ADR-0003-cross-platform-re-scope.md`.

Observing a running process (`damsel-observe`) is in scope as an optional layer over the static analysis, Linux first. It reuses existing tracing tools for collection where they do the job. See `docs/adr/ADR-0004-live-process-observation.md`.
