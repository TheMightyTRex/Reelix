# Reelix (TheMightyTRex fork): rules for AI agents

A Rust workspace: one self-hosted service for discovering, requesting, downloading and organising media. This repository is the fork of demonzoned/Reelix (`origin` is TheMightyTRex/Reelix; the default branch is `master`). Read `docs/FORK.md` first. Start from `~/Documents/Claude/README.md`.

## Map

| Where | What it holds |
|---|---|
| `crates/reelix-server` | The binary, setup wizard and wiring |
| `crates/reelix-api`, `reelix-api-types` | HTTP routes and their request and response types |
| `crates/reelix-core`, `reelix-db`, `migrations/` | Shared types, the database layer and SQL migrations |
| `crates/reelix-{library,import,pipeline,jobs}` | Library, importing, the grab pipeline and background jobs |
| `crates/reelix-{indexers,downloaders,direct,providers}` | Indexers, download clients, YouTube and Spotify downloads, metadata sources |
| `crates/reelix-{books,music,radio,subtitles,mediaserver,requests}` | Each media area, media servers and the request portal |
| `crates/reelix-web` | The web UI (wasm, built with Trunk; not in the default members) |
| `docs/`, `CHANGELOG.md` | Docs. `docs/FORK.md` says what the fork adds. Add each change under Unreleased |
| `docker/`, `packaging/`, `scripts/` | Images, installers, helper scripts |

## Commands

- Build and test (heavy: run through `/mnt/pool/build-cache/heavy-run-wt2`, which sets `CARGO_BUILD_JOBS=2`; keep targets under `/mnt/pool/build-cache`): `cargo test --locked`.
- Format: `cargo fmt --all -- --check`. Lint: `cargo clippy --locked --all-targets -- -D warnings`.
- Web: `cargo clippy --locked -p reelix-web --target wasm32-unknown-unknown -- -D warnings`; build with `(cd crates/reelix-web && trunk build --release)`.
- Scripts: `python3 -I scripts/test_reelix_find.py`.
- Dependencies: `cargo deny check`.

## How to change it

- Work in a worktree off `origin/master` under `/mnt/pool/build-cache/wt-<name>`. Never commit in `~/src/reelix`.
- Open a pull request, wait for CI to pass, then merge. A push to master runs only the short check job.
- Edit a pull request body with `gh api -X PATCH repos/TheMightyTRex/Reelix/pulls/<n> -F body=@file`. `gh pr edit` fails here.
- Lite, image tags and Starboard-only parts stay in the fork. A general fix also goes to upstream as its own pull request.
- Never restyle the Reelix screens: they keep upstream's design.

## Rules for every change

- Lightweight first: small servers matter. Measure memory before and after.
- Additive API changes only; Starboard calls this API (`tools/reelix-contract.sh` in Starboard checks it).
- One pattern, one part: reuse the existing helper or component.
- Writing: British English, sentence case, no em dashes, no contractions, never "See" or "Look" in text people read (name the thing instead), short sentences. The guide is `docs/CONTENT-DESIGN.md` in the design system.
- No employer or work client names anywhere. Sign as TheMightyTRexUK (GitHub owner TheMightyTRex); never use a personal name in repositories, docs, commits or pages.
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Releases, tags and anything on the live server need the owner's OK. Never release or tag on your own.
- Take the recommended choice on a question and record it in `~/Documents/Claude/DECISIONS-WAITING.md` as `[taken: recommended]`.
