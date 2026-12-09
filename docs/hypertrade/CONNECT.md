# Connect Claude, Codex and Telegram to HyperTrade

HyperTrade is self-hosted. Every client below talks to your own server with
your API key. Start in Sandbox (analyze) mode: orders are simulated until you
switch to Live.

## 1. Get your API key and host

1. Start HyperTrade (`uv run app.py`) and sign in.
2. Open `/apikey` and copy your API key. Keep it private.
3. Your host is `http://127.0.0.1:5000` locally, or your server's HTTPS address.

Below, `KEY` is the API key and `HOST` is the host.

## 2. Claude Code

Local (stdio):

```bash
claude mcp add hypertrade -- uv run --directory /path/to/vibe-trading mcp/mcpserver.py KEY HOST
```

Or copy the sample `.mcp.json` at the repository root (placeholders only) and
fill in the key and host.

Remote (HTTP) MCP, for a server you reach over HTTPS: enable Remote MCP in the
admin pages, then

```bash
claude mcp add --transport http hypertrade HOST/mcp
```

Claude signs in through the OAuth screen of your server. See
`install/Remote-MCP-readme.md`.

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
5. Check `analyzer_status`. Stay in Sandbox mode and place a test order
   ("buy 1 INFY on NSE, MIS"). Switch to Live only when you mean to.

Claude never receives a broker token or your broker keys. The login is started
by your HyperTrade server from the page, and the server checks the broker's
answer before it stores anything. Broker tokens expire daily around 3:00 AM
IST, so log in again each trading day.

If your server is reached by a public address, set `HYPERTRADE_PUBLIC_URL`
for the MCP server so the link uses that address instead of the loopback host.

## 7. Telegram

The owner can also control HyperTrade from Telegram. The bot commands are in
[TELEGRAM.md](TELEGRAM.md). Claude can send alerts with the `send_telegram_alert`
tool.
