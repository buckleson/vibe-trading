# Connect Claude, Codex and Telegram to HyperTrade

HyperTrade is self-hosted. Every client below talks to your own server with
your API key. The order that works on a fresh install is:

1. Sign in to HyperTrade (section 1).
2. Copy your API key from `/apikey` (section 1). This page opens before any
   broker login; the other pages (dashboard, orders, tools) wait for one.
3. Connect Claude, Codex or the SDK with the key (sections 2 to 5).
4. Log in to your broker, from the link Claude gives you (section 6).
5. Switch to Sandbox (analyzer) mode, then trade (section 6).

A broker login is needed even for simulated trades: Sandbox mode fills orders
at your broker's prices. No broker account? Choose Demo on the Broker page: it
signs in with no keys and fills at made-up prices. Until a broker is logged in, every `/api/v1` call with a
valid key answers 403 "Your API key is valid, but no broker is connected. ...",
and a wrong key answers 403 "Invalid API key. ...". Orders stay simulated until
you switch to Live.

## 1. Get your API key and host

1. Start HyperTrade (`uv run app.py`) and sign in. A new install first asks
   you to create the owner account on `/setup`.
2. Open `/apikey` and copy your API key (generate one if none is shown). Keep
   it private. No broker login is needed for this page.
3. Your host is `http://127.0.0.1:5000` locally, or your server's HTTPS address.

Below, `KEY` is the API key and `HOST` is the host.

## 2. Claude Code

Local (stdio):

```bash
claude mcp add hypertrade -- uv run --directory /path/to/vibe-trading mcp/mcpserver.py KEY HOST
```

Or copy `.mcp.json.example` at the repository root to `.mcp.json` (it holds placeholders only) and
fill in the key and host.

Remote (HTTP) MCP, for a server you reach over HTTPS: enable Remote MCP in the
admin pages, then

```bash
claude mcp add --transport http hypertrade HOST/mcp
```

Claude signs in through the OAuth screen of your server. See
`install/Remote-MCP-readme.md`.

HyperTrade Desktop users: to chat with Claude Code inside the app, choose it in
the Agent chat's model menu (every order waits for your Approve). To use it
from your own terminal instead, create a token in the AI clients (MCP) card on
the API Key page and run the command it shows; orders follow the Sandbox switch.

## 3. Claude Desktop

Edit `claude_desktop_config.json` (macOS: `~/Library/Application Support/Claude/`,
Windows: `%APPDATA%\Claude\`) and restart:

```json
{
  "mcpServers": {
    "hypertrade": {
      "command": "uv",
      "args": ["run", "--directory", "/path/to/vibe-trading", "mcp/mcpserver.py", "KEY", "HOST"]
    }
  }
}
```

## 4. Codex

Add to `~/.codex/config.toml`:

```toml
[mcp_servers.hypertrade]
command = "uv"
args = ["run", "--directory", "/path/to/vibe-trading", "mcp/mcpserver.py", "KEY", "HOST"]
```

## 5. REST and Python SDK

```bash
curl -s -X POST HOST/api/v1/brokerstatus \
  -H "Content-Type: application/json" -d '{"apikey": "KEY"}'
```

```python
from openalgo import api
client = api(api_key="KEY", host="HOST")
print(client.analyzerstatus())
```

## 6. Log in to Zerodha (or any configured broker) and trade

Save the broker's keys once on `/broker/config` (or in `.env`). Then, in Claude:

1. Ask: "Log me in to Zerodha."
2. Claude calls `broker_login_status`. If no broker is logged in, it calls
   `broker_login_link` and gives you the HyperTrade `/broker` address.
3. Open it in your browser, signed in to HyperTrade. Choose Zerodha, finish the
   Kite sign-in, and return.
4. Tell Claude to check again. `broker_login_status` shows the broker, that you
   are logged in, and the mode.
5. Check `analyzer_status`. If it says Live, ask Claude to switch to Sandbox
   mode (`analyzer_toggle`), or use the mode switch in the top bar; in
   Semi-Auto order mode only the top bar can switch it. The switch needs the
   broker login of step 3, because Sandbox fills use your broker's prices (or
   Demo's made-up prices).
6. Place a test order ("buy 1 INFY on NSE, MIS"). Switch to Live only when you
   mean to.

Claude never receives a broker token or your broker keys. The login is started
by your HyperTrade server from the page, and the server checks the broker's
answer before it stores anything. Broker tokens expire daily around 3:00 AM
IST, so log in again each trading day.

If your server is reached by a public address, set `HYPERTRADE_PUBLIC_URL`
for the MCP server so the link uses that address instead of the loopback host.

## Code mode

By default Claude sees every HyperTrade tool, which costs a lot of context.
Code mode shows two instead: `search_tools` to find a tool, and `run_code` to run
one short Python script that calls several tools and returns only the final
answer. It suits work like "scan these 30 symbols and list the ones above their
20-day average".

```bash
claude mcp add hypertrade -e OPENALGO_MCP_CODE_MODE=1 -- uv run --directory /path/to/vibe-trading mcp/mcpserver.py YOUR_API_KEY http://127.0.0.1:5000
```

Code mode is for the local (stdio) server only. Inside a script every tool is
`tools.<name>(...)` with keyword arguments, and returns plain data. Set `result`
to return a value; `print()` output comes back too:

```python
status = tools.broker_login_status()
rows = []
for symbol in ["INFY", "TCS", "SBIN"]:
    quote = tools.get_quote(symbol=symbol, exchange="NSE")
    rows.append({"symbol": symbol, "ltp": quote.get("data", {}).get("ltp")})
result = rows
```

A script may make 100 tool calls, run 30 seconds and return 20,000 characters of
printed output.

Limits you should know:

- The script runs in a separate process that never receives your API key or
  `.env`, and every tool call it makes is checked by the server. Read-only mode
  (`OPENALGO_MCP_READ_ONLY`) and the toolset filter (`OPENALGO_MCP_TOOLSETS`)
  therefore apply to scripts too.
- It is not an operating-system sandbox. The script runs as your user and could
  read files that user can read. Turn code mode on only for a client you would
  also let run code on this computer.
- Orders placed from a script obey Sandbox or Live exactly as the `place_order`
  tool does.

## 7. Telegram

The owner can also control HyperTrade from Telegram. The bot commands are in
[TELEGRAM.md](TELEGRAM.md). Claude can send alerts with the `send_telegram_alert`
tool.
