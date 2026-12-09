# Trade from Telegram

HyperTrade's Telegram bot reads your account (positions, funds, quotes, charts)
and can place orders. Every order asks you to confirm first.

Start in Sandbox mode. In Sandbox, orders are simulated and no real order
reaches your broker. Move to Live only after you have placed a few Sandbox
orders from Telegram and seen them in your orderbook.

## 1. Create the bot

1. In Telegram, open a chat with `@BotFather` and send `/newbot`.
2. Choose a name and a username. BotFather replies with a token.
3. In HyperTrade, open the Telegram page, paste the token and start the bot.

Keep the token private. Anyone with it can control the bot.

## 2. Link your chat

1. Open `/apikey` in HyperTrade and copy your API key.
2. In your chat with the new bot, send:

```
/link YOUR_API_KEY http://127.0.0.1:5000
```

Use your server's address instead if HyperTrade runs elsewhere. Delete the
message afterwards, since it contains your key. Only a chat linked with your
current API key can place orders; if you regenerate the key, link again.

## 3. Check the mode

Send `/mode` to see whether HyperTrade is in Sandbox or Live mode. Every order
confirmation also states the mode.

## Commands

| Command | What it does |
| --- | --- |
| `/buy SYMBOL QTY [EXCHANGE] [PRODUCT] [PRICE]` | Buy, after you confirm |
| `/sell SYMBOL QTY [EXCHANGE] [PRODUCT] [PRICE]` | Sell, after you confirm |
| `/short` | Same as `/sell` (an intraday short is a SELL in MIS) |
| `/cover` | Same as `/buy` (closes a short) |
| `/positions`, `/holdings`, `/funds`, `/pnl` | Account views |
| `/orderbook`, `/tradebook` | Orders and trades |
| `/quote SYMBOL [EXCHANGE]`, `/chart ...` | Prices and charts |
| `/closeall` | Close all open positions, after you confirm |
| `/mode` | View or switch Live and Sandbox |
| `/menu`, `/help` | Buttons and the command list |

Defaults: exchange `NSE`, product `MIS`, a market order. Give a price and it
becomes a limit order. The exchange, product and price can come in any order
after the quantity, except that a price is always the last word.

Examples:

```
/buy RELIANCE 10
/sell SBIN 5 NSE MIS 812.50
/buy NIFTY28MAR2420800CE 50 NFO NRML 120
/short TATAMOTORS 20
/cover TATAMOTORS 20
```

## How confirmation works

1. You send the command. The bot checks the input and replies with the order
   and the mode (SANDBOX or LIVE), with Confirm and Cancel buttons.
2. Press Confirm within 60 seconds. After that the order expires and you send
   the command again.
3. Each confirmation works once. A second tap does nothing, so a double tap
   cannot send two orders.
4. If you switch between Live and Sandbox after asking for an order, it is not
   sent. Ask again.

Orders go out with the strategy name `Telegram`, so you can find them in the
orderbook.

## Let Claude or Codex drive the same account

Claude and Codex can read and trade the same account through HyperTrade's MCP
server. See [CONNECT.md](CONNECT.md). Telegram and MCP share one broker session
and one mode, so Sandbox or Live applies to both.
