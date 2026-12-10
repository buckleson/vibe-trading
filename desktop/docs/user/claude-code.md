# Claude Code in the Agent

HyperTrade can use Claude Code, the program on this computer that you sign in
to with your Claude account, to answer in the Agent chat. It works with
HyperTrade's own tools (quotes, positions, orders and the rest of the Agent's
tools). It has no other way to touch your computer through HyperTrade, and
every order it asks for waits for your approval.

## What you need

- Claude Code installed, version 2.1.299 or later.
- Claude Code signed in, with your subscription or an API key.

Open Agent settings, Engines. It shows what HyperTrade found, whether it is
signed in, and the command to copy if it is not. If you installed or signed in
since, press **Re-check**.

## Choosing it

Open the chat's model menu and choose **Claude Code (your subscription)**
(or **Claude Code (API key)**) above the models. If it cannot be chosen, the
line under it says why. Choosing any model puts Claude Code away again. You can
set Low, Medium or High effort as with any model.

Claude Code chats take text only: remove an attached file, or choose another
model. The voice assistant and the `/trading` panel keep using your API model.
Up to two Claude Code replies run at the same time.

## Approving an order

When Claude Code wants to place, change or cancel an order, the chat shows
a card: "Claude Code is waiting for your approval." It shows the order, where it
goes ("Goes to Sandbox" or "Goes to Live (your broker account)") and the time at
which it is declined if you do not answer. Press **Approve** or **Reject**.

- Nothing is sent before you press Approve.
- No answer in 5 minutes, pressing Stop, closing HyperTrade or the reply
  ending all decline the order.
- Your risk limits still apply after you approve, and can still refuse it.

## Sandbox and Live

An approved order goes where the **Sandbox** switch was when you sent your
message. If you turn the switch while Claude Code is still answering, the order
is not sent and Claude Code is told to ask you again. Send a new message after
changing the switch.

## What is switched off

Claude Code runs in an empty folder with only HyperTrade's tools. Its own file,
shell and web tools, its hooks, slash commands and file mentions, and your
personal `CLAUDE.md` files are switched off. HyperTrade checks this at the
start of every reply and while it streams. If Claude Code uses anything else,
the reply is stopped and HyperTrade keeps Claude Code off for chats until you
press **Re-check** in Agent settings, Engines.

## If a reply stops

- "HyperTrade is still checking Claude Code": wait a few seconds and send
  again.
- Not signed in, or signed in unknown: run the command in Agent settings,
  Engines in a terminal, then press Re-check.
- The reply took longer than the time limit, or you pressed Stop: ask again.
- You reached your Claude usage limit: the reply says so. Choose another model
  or try later.
