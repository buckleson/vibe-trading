# Run HyperTrade locally

Tested pieces: everything below except the live Zerodha step, which needs your
own Kite Connect app and could not be reached from the build environment.

## 1. Get the code

```bash
git clone https://github.com/buckleson/vibe-trading.git hypertrade
```

```bash
cd hypertrade && git checkout claude/sweet-wozniak-kmwt3k
```

Needs Python 3.12+, [uv](https://docs.astral.sh/uv/) and Node.js 22 (for the
web screens).

## 2. Build the web screens (once, and after each update)

```bash
cd frontend && npm ci && npm run build && cd ..
```

## 3. Start the app

```bash
uv sync
```

```bash
uv run app.py
```

Run it in a normal terminal window (it refuses to start in the background; use
Docker for that, step 9). The first start creates `.env` with fresh secret
keys. Open http://127.0.0.1:5000.

## 4. Create your owner account and sign in

The first visit shows Setup: pick a username and password. Then sign in. You
land on the Broker page.

## 5. Get your API key

Profile menu, API Key (works before any broker login). Copy it.

## 6. Connect Zerodha

1. At https://developers.kite.trade create a Kite Connect app. Set its redirect
   URL to `http://127.0.0.1:5000/zerodha/callback`.
2. In HyperTrade, Broker page, choose Zerodha, Configure, paste the app's API
   key and secret, Save.
3. Login with Zerodha, sign in on Kite (password and TOTP). You come back to
   the HyperTrade dashboard.

Groww and the other brokers work the same way from their card on the Broker
page. Broker sessions end every day around 3 AM IST; sign in again each day.

## 7. Trade in Sandbox mode first (simulated money)

Switch the Live/Analyze toggle in the top bar to Analyze. You get 1 crore of
Sandbox capital; orders fill at live broker prices but no real order is sent.
Place a few orders from the order screens, the Python strategy host, Flow, or
the API:

```bash
curl -s -X POST http://127.0.0.1:5000/api/v1/placeorder -H "Content-Type: application/json" -d '{"apikey":"YOUR_API_KEY","strategy":"test","symbol":"SBIN","exchange":"NSE","action":"BUY","quantity":1,"pricetype":"MARKET","product":"MIS"}'
```

Check the result on the Analyzer page, or:

```bash
curl -s -X POST http://127.0.0.1:5000/api/v1/positionbook -H "Content-Type: application/json" -d '{"apikey":"YOUR_API_KEY"}'
```

Backtests: Tools, Portfolio Backtester or SIP Backtester (load history first
under Historify, or pick the broker as the data source).

## 8. Connect Claude Code (MCP)

```bash
claude mcp add hypertrade -- uv run --directory "$PWD" mcp/mcpserver.py YOUR_API_KEY http://127.0.0.1:5000
```

Then ask Claude: "Am I logged in to my broker?" (`broker_login_status`), "Give
me the Zerodha login link" (`broker_login_link`), "Buy 1 SBIN in Sandbox".
Claude Desktop and Codex setups: [CONNECT.md](CONNECT.md).

## 9. Docker instead of uv

Docker was not available in the build environment, so this path is untested.
Build and start from the repository with compose (`./docker-build.sh` creates
`.env` first, which compose mounts):

```bash
./docker-build.sh
```

Once the branch is merged to `main` (or tagged), CI also publishes the image
`ghcr.io/buckleson/vibe-trading:latest`.

## 10. Run the tests yourself

```bash
uv run pytest test/test_hypertrade_*.py -q -o addopts=""
```

```bash
uv run python scripts/hypertrade_demo.py
```

The demo runs a backtest and a Sandbox session on synthetic prices, offline,
and prints the tables in [demo-output.txt](demo-output.txt).

```bash
node scripts/hypertrade_e2e.mjs --base-url http://127.0.0.1:5000 --app-dir "$PWD"
```

The end-to-end check needs a fresh instance (it creates the owner account), or
set `HYPERTRADE_E2E_USER` and `HYPERTRADE_E2E_PASSWORD` to your existing one.
Results: [e2e-results.md](e2e-results.md).

## Telegram (parked)

Optional and set up last: [TELEGRAM.md](TELEGRAM.md).
