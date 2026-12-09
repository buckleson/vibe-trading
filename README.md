# HyperTrade

HyperTrade is a self-hosted algorithmic trading platform by Buckleson / HyperOx.
It gives one trader a web app, a REST API, a Python SDK and an MCP server on top of a
single broker login, so charts, options tools, strategies, alerts and AI agents all work
from the same session.

HyperTrade is a modified version of OpenAlgo by marketcalls. See [NOTICE](NOTICE).

## What you get

- Unified broker API (`/api/v1/`) for orders, quotes, positions and funds.
- Brokers include Zerodha and Groww, plus the other Indian brokers OpenAlgo supports.
- Sandbox mode (analyzer mode) for simulated trading with no real orders.
- Charting terminal, options analytics, no-code Flow builder, Python strategy host.
- Telegram control and alerts.
- MCP server so Claude Code, Codex and other agents can trade and read data.

## Quick start

### With uv

```bash
git clone https://github.com/buckleson/vibe-trading.git
cd vibe-trading
uv sync
uv run app.py
```

Open http://127.0.0.1:5000, create the owner account, then pick your broker under
Broker Configuration and log in. A first start creates `.env` for you.

### With Docker

```bash
docker run -d --name hypertrade -p 5000:5000 -p 8765:8765 \
  -v hypertrade-db:/app/db -v hypertrade-log:/app/log \
  ghcr.io/buckleson/vibe-trading:latest
```

Then open http://127.0.0.1:5000. For a compose setup, use `docker-compose.yaml` in this
repository.

## Sandbox mode

Switch to Sandbox mode from the toggle in the top bar. Orders, positions and funds are
simulated against live prices and never reach your broker. Use it to rehearse a strategy
before going Live.

## Claude Code, Codex and MCP

Agents authenticate with your HyperTrade API key and use the MCP server to place orders,
read positions and start a broker login. Setup steps are in
[docs/hypertrade/CONNECT.md](docs/hypertrade/CONNECT.md).

## Telegram

Link your Telegram chat from the Telegram page in the app to receive alerts and control
the desk from your phone. See [docs/hypertrade/TELEGRAM.md](docs/hypertrade/TELEGRAM.md).

## Documentation

Start at [docs/INDEX.md](docs/INDEX.md) and [docs/hypertrade/](docs/hypertrade/).

## License

AGPL-3.0, see [License.md](License.md). HyperTrade is derived from OpenAlgo; the
required notices are in [NOTICE](NOTICE). Modified source stays public.
