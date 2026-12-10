# HyperTrade Desktop

HyperTrade by Buckleson / HyperOx, as a desktop app: install it, sign in,
connect your broker and trade, all on your own computer.

HyperTrade Desktop is single-user and self-hosted. Your broker keys, API key and
data stay on your machine. Sandbox mode (analyzer mode) lets you try
strategies against simulated orders before anything goes live.

## Features

### AI Agent (`/agent`)

A built-in agent, on its own page and as the Assistant panel beside the
`/trading` chart:

- Reads quotes, depth, history, option chains, Greeks and your books through
  HyperTrade's own services, and in analyzer mode your sandbox account
- Draws price, open interest, gamma exposure, volatility surface and payoff
  charts in the chat, and marks levels, trend lines and zones on your chart
- Computes 128 indicators, the ones HyperTrade web's `openalgo.ta` offers,
  with the numbers of openalgo 2.0.5 (and 2.4.1's `rvi_volatility`).
  HyperTrade web runs 2.4.1, so its `psar`, `vwap`, `pivot_points` and where a
  few indicators start giving values can differ from the desktop's
- Writes OpenScript studies and strategies
- **Every order pauses for your approval**, with a kill switch and risk
  limits on Agent Config that are checked again after you approve
- Models from OpenAI, Anthropic, Gemini and other providers, a ChatGPT Plus
  or Pro plan, or a local model through Ollama or any OpenAI-compatible
  server; keys kept encrypted in HyperTrade's data, never in a file
- Claude Code can answer in the chat from the model menu (Agent settings,
  Engines shows whether it is installed and signed in); every order it asks
  for waits for your approval, and goes where the Sandbox switch was when you
  sent the message

## Build

Requirements: Node.js, and the Rust toolchain pinned in `rust-toolchain.toml`
(the Tauri system libraries are listed at https://tauri.app/start/prerequisites/).

```sh
npm ci
npm run build          # frontend only
npm run tauri build    # installers
```

The app does not check for or install updates by itself: no update address is
configured, so it never pulls releases from another project. Install a new
version from your own release page.

## Origin and license

HyperTrade Desktop is a rebrand of
[OpenAlgo Desktop](https://github.com/marketcalls/openalgo-desktop) by
marketcalls, licensed under the GNU Affero General Public License v3.0 (see
`License.md`). The source of this modified version is published under the same
license. Internal names (Rust modules, the `openalgo-charts` package, storage
keys, API paths) are kept from upstream on purpose, so upstream fixes keep
merging.
