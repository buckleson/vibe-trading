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
Docker for that, step 10). The first start creates `.env` with fresh secret
keys. Open http://127.0.0.1:5000.

To give HyperTrade its own window, without browser tabs or address bar, open it
as an app window:

```bash
google-chrome --app=http://127.0.0.1:5000
```

On macOS: `open -na "Google Chrome" --args --app=http://127.0.0.1:5000`. On
Windows: `start msedge --app=http://127.0.0.1:5000`.

## 4. Create your owner account and sign in

The first visit shows Setup: pick a username and password. Then sign in. You
land on the Broker page.

## 5. Get your API key

Profile menu, API Key (works before any broker login). Copy it.

## 6. Try it without a broker (Demo)

No broker account yet? On the Broker page choose Demo and click Login with
Demo. It signs you in at once, with no keys, and opens the dashboard in
Sandbox mode.

- Prices are made up. They move like a market during NSE hours and hold still
  outside market hours and on holidays.
- Demo lists 20 large NSE stocks plus NIFTY and BANKNIFTY. There is no F&O.
- Every order runs in Sandbox mode. A Live order is refused with "Demo has no
  exchange. Orders run in Sandbox mode. To trade for real, sign in to your
  broker on the Broker page."
- An existing `.env` needs `demo` in `VALID_BROKERS` before Demo shows on the
  Broker page. A new install already has it.

### Switch to Zerodha when ready

Close any open Demo Sandbox positions first. Then follow the steps below, and
on the Broker page click Login with Zerodha and confirm the switch. Sandbox
mode stays on, so your first orders there still run in Sandbox.

## 7. Connect Zerodha

1. At https://developers.kite.trade create a Kite Connect app. Set its redirect
   URL to `http://127.0.0.1:5000/zerodha/callback`.
2. In HyperTrade, Broker page, choose Zerodha, Configure, paste the app's API
   key and secret, Save.
3. Login with Zerodha, sign in on Kite (password and TOTP). You come back to
   the HyperTrade dashboard.

Groww and the other brokers work the same way from their card on the Broker
page. Broker sessions end every day around 3 AM IST; sign in again each day.

## 8. Trade in Sandbox mode first (simulated money)

Switch the Live/Analyze toggle in the top bar to Analyze. You get 1 crore of
Sandbox capital; orders fill at your broker's prices, or Demo's made-up prices, but no real order is sent.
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

## 9. Connect Claude Code (MCP)

```bash
claude mcp add hypertrade -- uv run --directory "$PWD" mcp/mcpserver.py YOUR_API_KEY http://127.0.0.1:5000
```

Then ask Claude: "Am I logged in to my broker?" (`broker_login_status`), "Give
me the Zerodha login link" (`broker_login_link`), "Buy 1 SBIN in Sandbox".
Claude Desktop and Codex setups: [CONNECT.md](CONNECT.md).

### The chat window inside HyperTrade

Every page has a chat button at the bottom right. It opens a chat window on the
same agent as the Agent page, so a conversation follows you from page to page.
Its header shows the engine or model in use and whether orders go to Sandbox or
Live; switch Live or Sandbox in the top bar.

HyperTrade looks for the Claude Code, Codex and Grok Build programs on this
computer by itself. To chat with Claude Code:

1. Install it and sign in once in a terminal: `claude auth login`.
2. In HyperTrade, Agent, Agent settings, Engines. Claude Code shows with its
   version, the program it found and whether it is signed in. Choose Set up,
   then Test. The test sends Claude Code one short request and checks that its
   own file, web and command tools are off; it takes up to three minutes.
3. Pick Claude Code in the chat window's model picker and ask away. Turn on
   Agent settings, Trading to let it place orders; each order waits for your
   Approve in the chat.

API keys for other providers (OpenAI, Anthropic, Gemini and more) go in Agent
settings, Models. Telegram and WhatsApp are under Chat apps, MCP servers under
Connectors.

Desktop: HyperTrade Desktop finds Claude Code and shows its version and
sign-in under Agent settings, Engines, and Claude Code can answer in the Agent
chat: choose it in the chat's model menu. Every order it asks for waits for your
Approve and goes where the Sandbox switch was when you sent the message (see
`desktop/docs/user/claude-code.md`). To work from Claude Code in your own
terminal instead, create a token in the AI clients (MCP) card on the API Key
page and run the command it shows; its orders follow the Sandbox switch as they
are sent.

The safety test needs Claude Code to reach Anthropic directly or through a
proxy that accepts a numeric address: HyperTrade checks where each connection
goes and then names that address to the proxy, so the program cannot be steered
to this computer's own services. Behind a proxy that only allows host names the
test ends as inconclusive.

## 10. Docker instead of uv

Docker was not available in the build environment, so this path is untested.
Build and start from the repository with compose (`./docker-build.sh` creates
`.env` first, which compose mounts):

```bash
./docker-build.sh
```

Once the branch is merged to `main` (or tagged), CI also publishes the image
`ghcr.io/buckleson/vibe-trading:latest`.

## 11. Run the tests yourself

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
