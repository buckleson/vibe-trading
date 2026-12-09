# ADR-001: HyperTrade baseline on OpenAlgo and OpenAlgo Desktop

Status: Accepted (2026-12-09)

## Context

HyperTrade is a rebrand of OpenAlgo (web, Flask + React) and OpenAlgo Desktop
(Tauri), both AGPL-3.0 by marketcalls. The earlier Buckleson desk work stays on
`main`; HyperTrade starts on a branch with a single root commit and no upstream
history.

## Decisions

1. **Layout.** OpenAlgo web at the repository root; OpenAlgo Desktop under
   `desktop/`. Both keep their own build systems.
2. **Surface-level rebrand only.** Every string, title and logo a user sees reads
   HyperTrade (by Buckleson / HyperOx). Internal identifiers (Python modules, the
   `openalgo` SDK package, `.env` keys, database names, API paths `/api/v1/`) are
   unchanged, so upstream fixes keep merging and existing SDK clients keep working.
   The logo is a plain text wordmark until real Buckleson/HyperOx files arrive;
   it lives in one component per app so the swap is one change.
3. **License.** AGPL-3.0 is kept, with a NOTICE crediting OpenAlgo. Modified
   source stays public (the repository is public).
4. **Authentication.** Single owner login is kept (one password, rebranded
   screens). Removing it was rejected: a deployed instance with a live broker
   session and no login lets anyone with the URL place real orders. Claude Code,
   MCP, REST and Telegram authenticate with the API key; Telegram additionally
   with the owner's linked chat.
5. **Reuse before build (YAGNI).** OpenAlgo already ships Zerodha and Groww
   plugins, the REST API, the Python SDK, a stdio and HTTP MCP server, a Telegram
   bot, Sandbox (simulated) trading and backtesters. HyperTrade adds only the
   gaps: MCP tools to start and check a broker login, Telegram order commands,
   CI/CD for this repository, and docs for connecting Claude and Codex.
6. **Delivery.** CI builds and tests on every push, publishes a Docker image to
   GHCR, and builds desktop installers into GitHub Releases on a `v*` tag. A
   Telegram message is sent when the build finishes, if the repository secrets
   `TELEGRAM_BOT_TOKEN` and `TELEGRAM_CHAT_ID` are set. No hosted server.

## Consequences

- Upstream OpenAlgo's `commit-dist` job (pushing built assets to `main`) is not
  carried over; `frontend/dist` is built in CI and in the Docker image.
- Internal names still say openalgo; that is deliberate (decision 2).
