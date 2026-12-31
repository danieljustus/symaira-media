# Agent Instructions: symaira-media

Symaira Media (`symmedia`): self-hosted media platform, part of the Symaira ecosystem as a specialized product (PB-2026-09-09 Revision 5). Rust server and CLI/MCP in one binary, server-rendered web UI, SwiftUI universal app (iOS, iPadOS, macOS, tvOS). Apache-2.0. Absorbs `symaira-watch`.

## Current state

- Planning is complete and approved (G5, D53). M1 (server and web, `docs/plans/2026-11-09-m1-server-und-web.md`), M2a (acquisition with external clients, `docs/plans/2026-11-09-m2a-erwerb.md`, phases 1 to 10) and M2b (built-in Usenet and torrent engines, `docs/plans/2026-11-10-m2b-eigene-engines.md`, phases 1 to 7) and M3 (macOS client and server app, `docs/plans/2026-11-10-m3-macos.md`, phases 1 to 8) are implemented and verified; the server was released up to v0.5.0 (GitHub releases with the notarized server DMG, 2026-12-01 to 2026-12-08, in the private archive repo; no registry image); from v0.6.0 (2026-12-14) releases come from this public repo (D97). The server app is notarized (`scripts/package-server-macos.sh --notarize`); the client is in internal TestFlight (`scripts/testflight.sh macos|ios|tvos|selbstbau --upload`, app record `com.symaira.media`). S10 external beta review passed on 2026-11-12 (privacy policy at `https://symaira.com/#/privacy`). M4 (iPhone and iPad, `docs/plans/2026-11-12-m4-iphone-ipad.md`), Stufe 2 books and audiobooks (`docs/plans/2026-11-13-stufe2-buecher-hoerbuecher.md`) and M5 Apple TV in the simulator (`docs/plans/2026-11-13-m5-apple-tv.md`, D80, D82) are done locally and in internal TestFlight; only internal TestFlight, no App Store submission (D81). The MVP roadmap is built. Open: validation by people per `docs/05-validierung-und-roadmap.md` section 4 (G-M1 to G-M5; G-S1 on a real Apple TV passed 2026-12-03). Apple TV remote acceptance: scheme `SymairaMediaTVAcceptance` against a signed-in simulator and a running server, not part of `make apple-check`. tvOS brand assets come from `apple/App/AppIcon.icon` via `scripts/tv-brand-assets.py`; regenerate, never edit by hand.
- Apple TV stays close to iPhone and iPad (D88): every change to the Apple app's pages is carried over to tvOS in the same commit as far as the remote allows; deviations only as recorded decisions (D87 no downloads, D89 topography behind Home's shelves from CoreKit, TV only for now; D95 replaced D86's area bar with dedicated media areas across all platforms; D109 several accounts at once on the shared Apple TV only, iPhone, iPad and Mac keep one account). Text below the last button needs `tvFocusStop()`, or the remote cannot scroll to it.
- Simple by default, advanced on request (D76, `docs/plans/2026-11-12-einfach-und-erweitert.md`): one-page setup (name and password), automatic media folder with Filme and Serien (`--media-root`), folder watch, per-account advanced view. New pages or sections for experts go behind `ctx.advanced()`; it is display only, never a right.
- Contract environment: `make contract` (Docker: SABnzbd, NZBGet, qBittorrent, Jellyfin, Emby, Sonarr, Radarr, Prowlarr, own NNTP servers incl. TLS and a gap server, tracker, seeder and test indexers in `tests/contract/`; the S3 post-processing cases read `S3_OUT`); `make check` stays without network and Docker. The torrent engine's unit tests run a librqbit seeder and a tiny tracker in-process. Acceptance scripts with the real binary and the image live outside the repo in the workspace's `builds/symaira-media/m2b/acceptance/`.
- Source of truth: `docs/README.md` (index), `docs/04-architektur.md`, `docs/04a-daten-und-vertraege.md`, `docs/adr/`, `docs/05-validierung-und-roadmap.md`, `docs/entscheidungen.md`.
- Spikes S2 to S10 done (`research/spikes/*/README.md`; S1, S6 and S7 ran on a private library and live outside the repo in the workspace's `Repos/_planning/symaira-media/research/spikes/`); S1 is done on macOS, in the tvOS simulator and on a real Apple TV 4K (G-S1, 2026-11-14 measured, A/V sync confirmed by Daniel 2026-12-03). Age ratings come from `crates/symmedia/ratings.json`, a copy of `research/spikes/s5/ratings.json` (regenerate with `build.py`, never edit by hand). The Docker image needs its glibc malloc settings (S4) and ships the unRAR clause (`licenses/`, D73). Next: validation by people, then the decision on App Store submission (D81). External testers get iPhone and iPad builds from `scripts/testflight.sh extern` only (D142).
- Test fixtures: `crates/symmedia/tests/fixtures/` (real ffprobe output, provenance in README there). Library tests use a fake ffprobe script that replays the fixture; tests never touch the network (`metadata::Offline`).

## Build and test

```bash
make check   # cargo fmt --check, clippy -D warnings, tests (via dev-external when installed)
make deny    # license allow list
```

Layout: `crates/symmedia-domain` (IO-free rules: permissions), `crates/symmedia` (binary, store with embedded migrations in `migrations/`, HTTP API). Every new route needs an entry in `access::ROUTES`; the rights-matrix test covers it automatically.
- Planning docs are German; code, identifiers and commit messages English.

## Git and GitHub (D52, D84, D97)

- Public repo since 2026-12-09, started with a fresh history (D97). Everything committed here is public: no names of family members, no home network addresses, absolute local paths or hostnames, no own subscriptions, accounts, indexers or providers, no titles from the own library, no named piracy services, no tester names or e-mails. Household-specific planning (idea, research, Mediarium comparison, archived doc versions, spikes S1, S6, S7, raw data) lives in the workspace's `Repos/_planning/symaira-media/`.
- The private repo `danieljustus/symaira-media-archiv` keeps the history up to 2026-12-09, issues and PRs #1 to #104 and the releases v0.1.0 to v0.5.0. Never add it as a remote or fetch from it here: its history holds household details and would be published with the next push.
- Develop locally on `main` and push `main` to `origin` = `danieljustus/symaira-media` as the remote checkpoint (D84 replaces the earlier no-push rule D56). Feature branches and worktrees stay local unless a PR is wanted.
- Issues and PRs are public: TestFlight feedback goes in without tester names, e-mails, screenshots or profile and library contents from screenshots.
- Commit identity: `88160656+danieljustus@users.noreply.github.com` only (repo-local config). No foreign co-author trailers.

## Hard rules from the architecture

- No GPL or AGPL code; FFmpeg only as separate process, LGPL build (D40). `cargo deny` with an Apache-compatible allow list.
- Destructive file operations only through journal and trash (ADR 0004). All mutations through the command core with proposal and approval (ADR 0003); agent keys can never approve.
- Permissions: deny by default per route, account permission set ∩ profile ∩ server rules, library filter inside queries (ADR 0011).
- Secrets only in the encrypted server store or as `symvault://` references; never in logs, fixtures, API or MCP output (ADR 0009, R22).
- No bundled indexers, trackers or sources; no DRM or captcha circumvention (R35).
- Metadata to agents only from open sources; TMDB display-only (ADR 0006).
- Platform scope: server on Linux amd64/arm64 (Docker) and macOS arm64; clients Apple platforms and web. No Windows or macOS Intel builds.

## Workspace rules

- Builds via the `dev-external` wrapper (`~/.local/bin/dev-external`); outputs under the workspace's `builds/symaira-media/<context>/<purpose>/` (workspace filing rules: `Dev/Verwaltung/ABLAGEREGELN.md`). The workspace is two levels above the main checkout (`Repos/symaira-media`); the Makefile and scripts derive it from `git rev-parse --git-common-dir`, so worktrees use the same folders.
- Spike raw output stays outside the repo in the workspace's `Repos/_planning/symaira-media/research/spikes/*/out/` (D55); `research/spikes/*/out/` is git-ignored.
- `docs/product-boundaries.md` is a byte-identical snapshot of `Symaira_Dev/Repos/docs/product-boundaries.md`; change the canonical file first, then sync all snapshots.
