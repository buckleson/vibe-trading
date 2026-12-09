# HyperTrade handoff

Branch: `claude/sweet-wozniak-kmwt3k` (single root commit `011df48`, no upstream
history). The earlier Buckleson desk is untouched on `main`.
Decisions: [ADR-001](ADR-001-hypertrade-baseline.md).

## What exists

| Area | State | Where |
| --- | --- | --- |
| Web app (Flask + React) | Rebranded to HyperTrade; text wordmark, H favicon | repo root |
| Desktop app (Tauri) | Rebranded; identifier `com.buckleson.hypertrade`; OpenAlgo updater removed | `desktop/` |
| Owner login | Kept (single owner). API key page opens before a broker login | `blueprints/apikey.py` |
| Brokers | All upstream plugins, Zerodha and Groww included | `broker/` |
| REST API | `/api/v1/` unchanged, plus `POST /api/v1/brokerstatus` | `restx_api/` |
| MCP | stdio and HTTP; new `broker_login_status`, `broker_login_link` | `mcp/mcpserver.py`, [CONNECT.md](CONNECT.md) |
| MCP code mode | Opt-in (`OPENALGO_MCP_CODE_MODE=1`, stdio): two tools, `search_tools` and `run_code`, run scripts in a child process | `mcp/code_mode.py`, `mcp/code_runner.py`, [CONNECT.md](CONNECT.md) |
| Telegram | `/buy /sell /short /cover` with single-use 60s confirmation | `services/telegram_bot_service.py`, [TELEGRAM.md](TELEGRAM.md) |
| Sandbox (simulated) trading, backtests | Upstream engines; two backtest bugs fixed | `sandbox/`, `portfolio/`, `sip/` |
| CI/CD | Tests, frontend and desktop builds, GHCR image on `main`/`v*`, desktop installers on `v*`, Telegram build notice | `.github/workflows/` |

## Bugs found and fixed during the build

1. `/api/v1/brokerstatus` answered 500 to a non-JSON body (now 400).
2. MCP `broker_login_link` returned a relative link with no base URL (now a clear error naming `HYPERTRADE_PUBLIC_URL`).
3. Telegram order buttons: double answer to one press; another chat could wipe the owner's confirmation.
4. Backtester reported 0% max drawdown for a portfolio that never rose above its start (upstream bug).
5. SIP backtest with `cost_model=flat_bps` crashed with 500 (upstream bug).
6. Before a broker login the owner could not reach the API key, and the API called a valid key "invalid".
7. Opening Profile, Devices or API Key before a broker login used up the sign-in rate limit and locked the owner out (upstream bug, made worse by item 6's new page).

## Evidence

- Functional Sandbox and backtest suites: `test/test_hypertrade_functional_*.py`; demo output with synthetic prices: [demo-output.txt](demo-output.txt) (`uv run python scripts/hypertrade_demo.py`).
- End-to-end on a running instance (browser, REST, MCP): [e2e-results.md](e2e-results.md), screenshots in `screenshots/` (`scripts/hypertrade_e2e.mjs`).
- CI backend test selection: no new failures against the baseline; the same 2 fail on both (they assert `HTTPS_PROXY` is unset, which this sandbox sets).
- Desktop: vitest 6657/6657, `cargo test --lib` 5647 passed.

## Not done, or needs the owner

- **Real broker.** Nothing here reached a broker or market data (blocked by this environment). Sandbox orders, the dashboard, tools and charts need a broker login, because Sandbox fills use live broker prices. Test with Zerodha on your machine: [CONNECT.md](CONNECT.md).
- **Telegram (parked by the owner).** Commands exist and are tested with fakes; not tried against a real bot. CI sends a build notice once repository secrets `TELEGRAM_BOT_TOKEN` and `TELEGRAM_CHAT_ID` exist.
- **Deployment.** The GHCR image publishes only from `main` or a `v*` tag; desktop installers only from a `v*` tag. Merging or tagging is the owner's call. The Download page assumes asset names `HyperTrade_1.0.12_*`; check them against the first release.
- **Logos.** Text wordmark placeholder: `frontend/src/components/brand/Wordmark.tsx`, `desktop/src/components/layout/Wordmark.tsx`.
- **Still says OpenAlgo on purpose:** internal identifiers, the `openalgo` SDK package, stored names (`OpenAlgo Agent` order tag on the web, keychain service), developer labels like "OpenAlgo symbol", desktop links to upstream community pages.
- **Headless dev server.** `uv run app.py` exits without a terminal (upstream Werkzeug guard); run it in a terminal, or use the Docker image.
- **Pre-existing upstream test failures** left alone: `test_position_read_failure.py` (KeyError 'sahi' at collection), two `test_apilog_strips_api_key.py` cases (missing settings table), the two proxy-env agent tests.

## Next steps

1. Owner: run locally, connect Zerodha, switch to Sandbox, place a few simulated orders.
2. Merge the branch (or tag `v1.0.0`) to publish the Docker image and desktop installers.
3. Telegram: add the two repository secrets; then live-test the bot commands.
4. Replace the wordmark with real Buckleson / HyperOx logo files.
