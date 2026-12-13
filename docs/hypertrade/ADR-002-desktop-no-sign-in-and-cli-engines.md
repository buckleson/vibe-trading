# ADR-002: Desktop without its own sign-in, and four CLI engines

Status: Accepted (2026-12-13). Supersedes ADR-001 decision 4 for the desktop
app only; the web app keeps its owner login.

## Context

The owner wants HyperTrade Desktop to open straight to trading: no account
setup, no password, no login code. The Agent chat should run on whichever AI
command-line tool the trader already has (detected automatically), or on API
keys the trader enters, and offer to install OpenCode when no tool is found.
Nothing should be sent to a third party that the trader did not ask for.

## Decisions

1. **No app sign-in on the desktop.** Setup, login, password change, login
   TOTP, "start fresh" and account reset are removed. Broker sign-in (OAuth,
   TOTP card) is unchanged. The single `users` row stays as the local account
   so device grants and history keep their owner.
2. **Keys in an owner-only key file.** The data-encryption key and the API-key
   pepper live in `data-keys.bin` in the app data folder, created owner-only
   (0600, the data folder's ACL on Windows) and read at launch, so the app is
   unlocked from start. A copied data folder now opens everything; that is
   accepted (single user, own computer). The OS keychain and Argon2 password
   wrapping are removed.
3. **Existing installs start fresh once.** Without the old password the old
   keys cannot be opened, so the first start of this build drops every
   encrypted value (broker keys and tokens, API key, Telegram, agent keys and
   the like), keeps the account, settings and all trading history, issues a
   new API key and shows a one-time notice.
4. **Screens are for this computer only.** With no login, the UI, Socket.IO and
   every former signed-in route answer only to this computer (loopback with the
   app's own Host and no forwarding header). The LAN and the tunnel reach only
   the public list: `/api/v1`, `/mcp`, the webhooks, broker callbacks and the
   device sign-in endpoints. The session cookie and CSRF token stay, so a web
   page in the trader's browser still cannot drive the screens.
5. **The API key stays** for outside tools (TradingView, SDK, Amibroker, MCP,
   the 8765 feed, webhooks).
6. **Four CLI engines.** Claude Code, OpenCode, Codex CLI and Gemini CLI are
   detected. Claude Code keeps order tools with per-order approval, because
   its confinement is verified at launch (exact tool list) and by the
   tripwire. OpenCode, Codex and Gemini run chat-only (read tools such as
   quotes, positions, order book; no order tools) because their CLIs cannot
   prove before a tool runs that only our tools are callable. An engine is
   promoted to order tools only for a version a test has proved.
7. **API keys and CLIs both work.** The existing provider settings (API keys)
   stay; the model picker lists detected CLIs beside configured providers.
8. **Install OpenCode.** When no CLI is detected the Agent offers an Install
   OpenCode button. After the trader confirms, the app runs OpenCode's
   official installer (macOS, Linux) or `npm install -g` (Windows, when npm is
   present) as an argument list, with a timeout, then detects again.
9. **No telemetry.** The launch-time download of the model price table from
   GitHub is removed (the bundled copy is used), and the scheduled update check
   is removed. The app contacts only what the trader sets up: their broker,
   their AI provider or CLI, Telegram/WhatsApp, the tunnel.

## Consequences

- Anyone signed in to the trader's computer account can use the app, and any
  local program can call the screens' routes (CSRF stops browsers, not local
  programs). Recorded as a residual.
- LAN users lose the screens; LAN access now means API, webhooks, MCP and
  devices.
- Large deletion across the security, session and auth code; tests that assert
  sign-in behaviour are removed or rewritten.
