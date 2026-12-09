"""Telegram /buy, /sell, /short and /cover: parse, confirm once, send once.

An order typed into Telegram is held until the account that typed it presses
Confirm, within ORDER_CONFIRM_TTL_SECONDS, in the same trading mode it was
shown in. These tests pin what services/telegram_bot_service.py promises:

* the parser turns every accepted form into the right order and every refused
  one into a sentence a trader can act on, never an exception;
* only the linked owner (stored key equal to this instance's key) may stage or
  confirm, and a press by anybody else claims nothing and sends nothing;
* one Confirm is one placeorder, whatever the timing (double press, expired
  token, cancelled token, many threads racing for one token);
* a mode change between staging and Confirm stops the order;
* the send path reports the order id, and a failure without leaking internals.
"""

from __future__ import annotations

import asyncio
import threading
import types

import pytest

OWNER_KEY = "the-owners-api-key"
OWNER = 101
STRANGER = 666  # linked, but with a key that is not this instance's
OTHER_OWNER = 202  # linked with this instance's key, but did not stage the order
UNLINKED = 777
CHAT = 5050

#: Words that must never reach a trader: exception classes and debugging noise.
LEAK_WORDS = ("Traceback", "Exception", "Error(", "ValueError", "KeyError", "RuntimeError")


def _assert_plain(text: str) -> None:
    for word in LEAK_WORDS:
        assert word not in text, f"{word!r} leaked into a trader message: {text!r}"


# ---------------------------------------------------------------------------
# Fakes
# ---------------------------------------------------------------------------


class _Message:
    def __init__(self, text: str):
        self.text = text
        self.replies: list[str] = []
        self.markups: list = []

    async def reply_text(self, text, reply_markup=None, **_kwargs):
        self.replies.append(text)
        self.markups.append(reply_markup)


class _Query:
    def __init__(self, data: str, telegram_id: int):
        self.data = data
        self.from_user = types.SimpleNamespace(id=telegram_id)
        self.message = types.SimpleNamespace(chat=types.SimpleNamespace(id=CHAT))
        self.edits: list[str] = []
        self.answers: list[tuple] = []

    async def answer(self, *args, **kwargs):
        self.answers.append((args, kwargs))

    async def edit_message_text(self, text, **_kwargs):
        self.edits.append(text)


class _Bot:
    def __init__(self):
        self.sent: list[tuple[int, str]] = []

    async def send_message(self, chat_id, text, **_kwargs):
        self.sent.append((chat_id, text))


class _Client:
    """The linked account's SDK client; records every placeorder."""

    def __init__(self):
        self.calls: list[dict] = []
        self.reply: object = {"status": "success", "orderid": "250101000000123"}

    def placeorder(self, **kwargs):
        self.calls.append(kwargs)
        if isinstance(self.reply, BaseException):
            raise self.reply
        return self.reply


@pytest.fixture
def bot(monkeypatch):
    import services.telegram_bot_service as tg
    from database import settings_db

    links = {
        OWNER: {"username": "trader", "api_key": OWNER_KEY, "host_url": "http://127.0.0.1:5000"},
        OTHER_OWNER: {
            "username": "trader",
            "api_key": OWNER_KEY,
            "host_url": "http://127.0.0.1:5000",
        },
        STRANGER: {"username": "x", "api_key": "stale-key", "host_url": "http://127.0.0.1:5000"},
    }
    state = types.SimpleNamespace(analyze=True)

    monkeypatch.setattr(tg, "get_bot_config", lambda: {"bot_token": "1:a", "is_active": False})
    monkeypatch.setattr(tg, "update_bot_config", lambda values: True)
    monkeypatch.setattr(tg, "log_command", lambda *args, **kwargs: None)
    monkeypatch.setattr(
        tg, "get_username_by_apikey", lambda key: "trader" if key == OWNER_KEY else None
    )
    monkeypatch.setattr(tg, "get_telegram_user", lambda telegram_id: links.get(telegram_id))
    monkeypatch.setattr(tg, "get_user_credentials", lambda telegram_id: links.get(telegram_id))
    monkeypatch.setattr(settings_db, "get_analyze_mode", lambda: state.analyze)

    tg._pending_orders.clear()
    svc = tg.TelegramBotService()
    client = _Client()
    for telegram_id in (OWNER, OTHER_OWNER, STRANGER):
        svc.sdk_clients[telegram_id] = client
    svc.tg, svc.client, svc.state, svc.links = tg, client, state, links
    yield svc
    tg._pending_orders.clear()


def _command(svc, text: str, telegram_id: int = OWNER) -> _Message:
    """Type a command (with its words) into the chat and return the reply."""
    message = _Message(text)
    update = types.SimpleNamespace(
        effective_user=types.SimpleNamespace(id=telegram_id, username="u"),
        effective_chat=types.SimpleNamespace(id=CHAT),
        message=message,
    )
    context = types.SimpleNamespace(args=text.split()[1:], user_data={})
    asyncio.run(svc.cmd_order(update, context))
    return message


def _press(svc, data: str, telegram_id: int = OWNER) -> tuple[_Query, _Bot]:
    query = _Query(data, telegram_id)
    bot = _Bot()
    update = types.SimpleNamespace(callback_query=query)
    context = types.SimpleNamespace(bot=bot, user_data={})
    asyncio.run(svc.button_callback(update, context))
    return query, bot


def _token(message: _Message) -> str:
    """The token carried by the Confirm button of the last reply."""
    markup = message.markups[-1]
    assert markup is not None, f"no buttons offered: {message.replies}"
    confirm, cancel = markup.inline_keyboard[0]
    assert confirm.text == "Confirm" and cancel.text == "Cancel"
    token = confirm.callback_data.removeprefix("ord_ok:")
    assert cancel.callback_data == f"ord_no:{token}"
    return token


def _order(**over) -> dict:
    order = {
        "symbol": "SBIN",
        "action": "BUY",
        "quantity": 1,
        "exchange": "NSE",
        "product": "MIS",
        "price_type": "MARKET",
        "price": None,
    }
    order.update(over)
    return order


# ---------------------------------------------------------------------------
# Parser
# ---------------------------------------------------------------------------


def _parse(command: str, *args: str):
    from services.telegram_bot_service import parse_order_args

    return parse_order_args(command, list(args))


@pytest.mark.parametrize(
    "args, expected",
    [
        (("RELIANCE", "10"), {}),
        (("reliance", "10"), {}),
        (("RELIANCE", "10", "BSE"), {"exchange": "BSE"}),
        (("RELIANCE", "10", "bse"), {"exchange": "BSE"}),
        (("RELIANCE", "10", "CNC"), {"product": "CNC"}),
        (("RELIANCE", "10", "nrml"), {"product": "NRML"}),
        (("RELIANCE", "10", "NSE", "CNC"), {"product": "CNC"}),
        (("RELIANCE", "10", "CNC", "BSE"), {"exchange": "BSE", "product": "CNC"}),
        (
            ("RELIANCE", "10", "812.50"),
            {"price_type": "LIMIT", "price": 812.5},
        ),
        (
            ("RELIANCE", "10", "BSE", "812.5"),
            {"exchange": "BSE", "price_type": "LIMIT", "price": 812.5},
        ),
        (
            ("RELIANCE", "10", "nrml", "nfo", "1"),
            {"exchange": "NFO", "product": "NRML", "price_type": "LIMIT", "price": 1.0},
        ),
        (
            ("RELIANCE", "10", "BSE", "CNC", "812.5"),
            {"exchange": "BSE", "product": "CNC", "price_type": "LIMIT", "price": 812.5},
        ),
    ],
)
def test_every_argument_form_parses_to_the_right_order(args, expected):
    order, error = _parse("buy", *args)
    assert error is None
    want = _order(symbol="RELIANCE", quantity=10, **expected)
    assert order == want


@pytest.mark.parametrize(
    "symbol", ["M&M", "BAJAJ-AUTO", "nifty28mar2420800ce", "VEDL25APR24292.5CE"]
)
def test_symbols_with_punctuation_and_lowercase_are_accepted_and_uppercased(symbol):
    order, error = _parse("buy", symbol, "1")
    assert error is None
    assert order["symbol"] == symbol.upper()


@pytest.mark.parametrize(
    "command, action",
    [("buy", "BUY"), ("cover", "BUY"), ("sell", "SELL"), ("short", "SELL")],
)
def test_alias_commands_map_to_the_right_side(command, action):
    order, error = _parse(command, "SBIN", "1")
    assert error is None
    assert order["action"] == action


def test_the_four_commands_are_the_ones_registered():
    from services.telegram_bot_service import ORDER_COMMAND_ACTIONS

    assert ORDER_COMMAND_ACTIONS == {"buy": "BUY", "cover": "BUY", "sell": "SELL", "short": "SELL"}


@pytest.mark.parametrize("qty", ["0", "-1", "1.5", "abc", "", "1e3", "ten"])
def test_a_bad_quantity_is_refused_in_plain_words(qty):
    order, error = _parse("buy", "SBIN", qty)
    assert order is None
    assert "Quantity must be a whole number above zero" in error
    _assert_plain(error)


def test_a_huge_quantity_is_passed_through_for_the_platform_to_judge():
    # The parser sets no upper bound; the platform's order validation and the
    # broker's freeze limits decide. Pinned so a change here is deliberate.
    order, error = _parse("buy", "SBIN", "99999999999999999999")
    assert error is None
    assert order["quantity"] == 99999999999999999999


@pytest.mark.parametrize("price", ["0", "-5", "abc", "nan", "inf", "-inf", "0.0"])
def test_a_bad_price_is_refused_in_plain_words(price):
    order, error = _parse("buy", "SBIN", "1", price)
    assert order is None
    assert f"'{price}' is not a valid price" in error
    assert "Leave the price out for a market order" in error
    _assert_plain(error)


@pytest.mark.parametrize(
    "args",
    [(), ("SBIN",), ("SBIN", "1", "NSE", "MIS", "800", "extra")],
)
def test_too_few_or_too_many_words_show_the_usage(args):
    from services.telegram_bot_service import ORDER_USAGE

    order, error = _parse("buy", *args)
    assert order is None
    assert error == ORDER_USAGE


def test_an_unknown_command_word_shows_the_usage():
    from services.telegram_bot_service import ORDER_USAGE

    assert _parse("long", "SBIN", "1") == (None, ORDER_USAGE)


@pytest.mark.parametrize(
    "args, bad",
    [
        (("SBIN", "1", "NASDAQ", "MIS"), "NASDAQ"),
        (("SBIN", "1", "NSE", "BO", "800"), "BO"),
        (("SBIN", "1", "INTRADAY", "800"), "INTRADAY"),
        # A price must come last; in front of an exchange it is not understood.
        (("SBIN", "1", "800", "NSE"), "800"),
    ],
)
def test_an_unknown_exchange_or_product_is_named_with_the_choices(args, bad):
    order, error = _parse("buy", *args)
    assert order is None
    assert f"'{bad}' is not an exchange or product I know" in error
    assert "Exchanges: NSE" in error and "Products: CNC, NRML, MIS" in error
    _assert_plain(error)


def test_an_unknown_word_in_the_last_place_reads_as_a_bad_price():
    order, error = _parse("buy", "SBIN", "1", "NASDAQ")
    assert order is None
    assert "'NASDAQ' is not a valid price" in error


def test_a_second_exchange_is_not_silently_accepted():
    order, error = _parse("buy", "SBIN", "1", "NSE", "BSE")
    assert order is None
    _assert_plain(error)


@pytest.mark.parametrize("symbol", ["SB IN;", "SBIN'--", "<b>", "$SBIN"])
def test_a_symbol_that_is_not_a_symbol_is_refused(symbol):
    order, error = _parse("buy", symbol, "1")
    assert order is None
    assert "does not look like a symbol" in error


# ---------------------------------------------------------------------------
# Who may stage an order
# ---------------------------------------------------------------------------


def test_an_unlinked_chat_is_told_to_link_and_nothing_is_staged(bot):
    message = _command(bot, "/buy SBIN 1", UNLINKED)
    assert message.replies == ["Please link your account first using /link"]
    assert bot.tg._pending_orders == {}


def test_a_link_with_a_stale_key_is_told_to_link_again(bot):
    message = _command(bot, "/buy SBIN 1", STRANGER)
    assert message.replies == [bot.tg.LINK_AGAIN_MESSAGE]
    assert bot.tg._pending_orders == {}


def test_the_linked_owner_is_shown_the_order_with_two_buttons(bot):
    message = _command(bot, "/sell sbin 5 nse cnc 812.5")
    token = _token(message)
    pending = bot.tg._pending_orders[token]
    assert pending["telegram_id"] == OWNER and pending["chat_id"] == CHAT
    assert pending["order"] == _order(
        symbol="SBIN",
        action="SELL",
        quantity=5,
        product="CNC",
        price_type="LIMIT",
        price=812.5,
    )
    assert "SELL 5 SBIN NSE CNC LIMIT at 812.5" in message.replies[-1]
    assert bot.client.calls == []


@pytest.mark.parametrize("word, action", [("/short", "SELL"), ("/cover", "BUY")])
def test_the_command_word_is_read_from_the_message(bot, word, action):
    message = _command(bot, f"{word}@HyperTradeBot SBIN 1")
    assert bot.tg._pending_orders[_token(message)]["order"]["action"] == action


def test_a_parse_error_reaches_the_owner_and_nothing_is_staged(bot):
    message = _command(bot, "/buy SBIN abc")
    assert "Quantity must be a whole number" in message.replies[-1]
    assert message.markups[-1] is None
    assert bot.tg._pending_orders == {}


# ---------------------------------------------------------------------------
# The confirmation
# ---------------------------------------------------------------------------


def test_the_summary_says_sandbox_in_analyzer_mode(bot):
    bot.state.analyze = True
    text = _command(bot, "/buy SBIN 1").replies[-1]
    assert "SANDBOX mode: no real order will be sent." in text
    assert "LIVE" not in text
    assert "within 60 seconds" in text


def test_the_summary_says_live_in_live_mode(bot):
    bot.state.analyze = False
    text = _command(bot, "/buy SBIN 1").replies[-1]
    assert "LIVE mode: this sends a REAL order to your broker." in text
    assert "SANDBOX" not in text


@pytest.mark.parametrize(
    "command, expected, price",
    [
        (
            "/buy reliance 10",
            {
                "symbol": "RELIANCE",
                "action": "BUY",
                "exchange": "NSE",
                "price_type": "MARKET",
                "product": "MIS",
                "quantity": 10,
            },
            None,
        ),
        (
            "/short sbin 5 bse nrml 812.50",
            {
                "symbol": "SBIN",
                "action": "SELL",
                "exchange": "BSE",
                "price_type": "LIMIT",
                "product": "NRML",
                "quantity": 5,
            },
            "812.5",
        ),
    ],
)
def test_confirm_sends_exactly_one_order_with_the_right_fields(bot, command, expected, price):
    token = _token(_command(bot, command))
    query, tgbot = _press(bot, f"ord_ok:{token}")
    assert len(bot.client.calls) == 1
    call = bot.client.calls[0]
    want = dict(expected, strategy="Telegram")
    if price is not None:
        want["price"] = price
    assert call == want
    assert token not in bot.tg._pending_orders
    assert query.edits == ["Sending your order..."]
    assert len(tgbot.sent) == 1 and tgbot.sent[0][0] == CHAT


def test_cancel_discards_and_a_later_confirm_sends_nothing(bot):
    token = _token(_command(bot, "/buy SBIN 1"))
    query, _ = _press(bot, f"ord_no:{token}")
    assert query.edits == ["Order cancelled. Nothing was sent."]
    assert token not in bot.tg._pending_orders
    query, tgbot = _press(bot, f"ord_ok:{token}")
    assert bot.client.calls == []
    assert query.edits == ["This order was already sent or cancelled."]
    assert tgbot.sent == []


def test_an_expired_token_is_refused(bot, monkeypatch):
    clock = [1000.0]
    monkeypatch.setattr(bot.tg, "time", types.SimpleNamespace(monotonic=lambda: clock[0]))
    token = _token(_command(bot, "/buy SBIN 1"))
    clock[0] += bot.tg.ORDER_CONFIRM_TTL_SECONDS  # exactly at the deadline counts as expired
    query, tgbot = _press(bot, f"ord_ok:{token}")
    assert bot.client.calls == []
    assert query.edits == ["This order expired. Send the command again to place it."]
    assert tgbot.sent == []
    assert token not in bot.tg._pending_orders


def test_a_token_just_inside_its_deadline_is_sent(bot, monkeypatch):
    clock = [1000.0]
    monkeypatch.setattr(bot.tg, "time", types.SimpleNamespace(monotonic=lambda: clock[0]))
    token = _token(_command(bot, "/buy SBIN 1"))
    clock[0] += bot.tg.ORDER_CONFIRM_TTL_SECONDS - 0.01
    _press(bot, f"ord_ok:{token}")
    assert len(bot.client.calls) == 1


def test_a_double_confirm_sends_once(bot):
    token = _token(_command(bot, "/buy SBIN 1"))
    _press(bot, f"ord_ok:{token}")
    query, tgbot = _press(bot, f"ord_ok:{token}")
    assert len(bot.client.calls) == 1
    assert query.edits == ["This order was already sent or cancelled."]
    assert tgbot.sent == []


def test_an_unknown_token_sends_nothing(bot):
    query, _ = _press(bot, "ord_ok:deadbeef0000")
    assert bot.client.calls == []
    assert query.edits == ["This order was already sent or cancelled."]


@pytest.mark.parametrize("threads", [2, 16, 64])
def test_racing_claims_on_one_token_give_exactly_one_order(bot, threads):
    tg = bot.tg
    token = tg.stage_pending_order(OWNER, CHAT, _order(), analyze=True)
    barrier = threading.Barrier(threads)
    results: list = []
    results_lock = threading.Lock()

    def claim():
        barrier.wait()
        outcome = tg.claim_pending_order(token, OWNER)
        with results_lock:
            results.append(outcome)

    workers = [threading.Thread(target=claim) for _ in range(threads)]
    for worker in workers:
        worker.start()
    for worker in workers:
        worker.join(10)
    assert len(results) == threads
    wins = [pending for pending, _ in results if pending is not None]
    assert len(wins) == 1
    assert wins[0]["order"] == _order()
    assert sorted(reason for _, reason in results if reason) == ["gone"] * (threads - 1)


def test_the_twenty_first_pending_order_drops_the_oldest(bot):
    tg = bot.tg
    assert tg._MAX_PENDING_ORDERS == 20
    tokens = [tg.stage_pending_order(OWNER, CHAT, _order(quantity=i + 1), True) for i in range(20)]
    assert len(tg._pending_orders) == 20
    newest = tg.stage_pending_order(OWNER, CHAT, _order(quantity=21), True)
    assert len(tg._pending_orders) == 20
    assert tokens[0] not in tg._pending_orders
    assert all(t in tg._pending_orders for t in tokens[1:] + [newest])
    # The dropped order's Confirm reads as gone and sends nothing.
    query, _ = _press(bot, f"ord_ok:{tokens[0]}")
    assert bot.client.calls == []
    assert query.edits == ["This order was already sent or cancelled."]
    # The newest one still goes through.
    _press(bot, f"ord_ok:{newest}")
    assert [c["quantity"] for c in bot.client.calls] == [21]


def test_expired_orders_are_swept_before_the_cap_drops_a_live_one(bot, monkeypatch):
    tg = bot.tg
    clock = [1000.0]
    monkeypatch.setattr(tg, "time", types.SimpleNamespace(monotonic=lambda: clock[0]))
    old = [tg.stage_pending_order(OWNER, CHAT, _order(), True) for _ in range(19)]
    clock[0] += 30
    fresh = tg.stage_pending_order(OWNER, CHAT, _order(), True)
    clock[0] += 31  # the 19 old ones are past their deadline, the fresh one is not
    tg.stage_pending_order(OWNER, CHAT, _order(), True)
    assert fresh in tg._pending_orders
    assert not any(t in tg._pending_orders for t in old)
    assert len(tg._pending_orders) == 2


@pytest.mark.parametrize("staged, now", [(True, False), (False, True)])
def test_a_mode_change_between_staging_and_confirm_stops_the_order(bot, staged, now):
    bot.state.analyze = staged
    token = _token(_command(bot, "/buy SBIN 1"))
    bot.state.analyze = now
    query, tgbot = _press(bot, f"ord_ok:{token}")
    assert bot.client.calls == []
    assert query.edits == [
        "The trading mode changed after you asked for this order, so it was not sent. "
        "Send the command again to place it."
    ]
    assert tgbot.sent == []
    # The order is used up: switching back and pressing again sends nothing.
    bot.state.analyze = staged
    _press(bot, f"ord_ok:{token}")
    assert bot.client.calls == []


# ---------------------------------------------------------------------------
# A press by somebody other than the owner
# ---------------------------------------------------------------------------


def test_another_linked_owner_pressing_confirm_is_refused_and_claims_nothing(bot):
    token = _token(_command(bot, "/buy SBIN 1"))
    query, tgbot = _press(bot, f"ord_ok:{token}", OTHER_OWNER)
    assert bot.client.calls == []
    assert token in bot.tg._pending_orders
    assert query.edits == []
    assert tgbot.sent == []
    assert query.answers[-1] == (
        ("This order was not placed from your account.",),
        {"show_alert": True},
    )
    # The owner can still confirm it.
    _press(bot, f"ord_ok:{token}")
    assert len(bot.client.calls) == 1


@pytest.mark.parametrize("presser", [STRANGER, UNLINKED])
@pytest.mark.parametrize("button", ["ord_ok", "ord_no"])
def test_a_chat_without_this_instances_key_pressing_the_owners_buttons_changes_nothing(
    bot, presser, button
):
    token = _token(_command(bot, "/buy SBIN 1"))
    query, tgbot = _press(bot, f"{button}:{token}", presser)
    assert bot.client.calls == []
    assert token in bot.tg._pending_orders
    # The owner's confirmation is left as it is; the presser gets one alert.
    assert query.edits == []
    assert tgbot.sent == []
    assert query.answers == [
        (("This order was not placed from your account.",), {"show_alert": True})
    ]
    # The owner can still confirm it.
    _press(bot, f"ord_ok:{token}")
    assert len(bot.client.calls) == 1


def test_the_owner_with_a_stale_key_pressing_confirm_is_told_to_link_again(bot):
    token = _token(_command(bot, "/buy SBIN 1"))
    bot.links[OWNER]["api_key"] = "stale-key"
    query, tgbot = _press(bot, f"ord_ok:{token}")
    assert bot.client.calls == []
    assert token in bot.tg._pending_orders
    assert query.edits == [bot.tg.LINK_AGAIN_MESSAGE]
    assert len(query.answers) == 1
    assert tgbot.sent == []


def test_a_cancel_after_the_order_was_sent_does_not_say_cancelled(bot):
    token = _token(_command(bot, "/buy SBIN 1"))
    _press(bot, f"ord_ok:{token}")
    query, _ = _press(bot, f"ord_no:{token}")
    assert query.edits == ["This order was already sent or cancelled."]
    assert len(query.answers) == 1


def test_another_account_cannot_discard_the_owners_order(bot):
    token = _token(_command(bot, "/buy SBIN 1"))
    _press(bot, f"ord_no:{token}", OTHER_OWNER)
    assert token in bot.tg._pending_orders


def test_claim_by_another_account_leaves_the_order_in_place():
    import services.telegram_bot_service as tg

    tg._pending_orders.clear()
    try:
        token = tg.stage_pending_order(OWNER, CHAT, _order(), True)
        assert tg.claim_pending_order(token, OTHER_OWNER) == (None, "not_owner")
        assert token in tg._pending_orders
        pending, reason = tg.claim_pending_order(token, OWNER)
        assert reason is None and pending["order"] == _order()
        assert tg.claim_pending_order(token, OWNER) == (None, "gone")
    finally:
        tg._pending_orders.clear()


def test_the_order_confirm_button_is_checked_at_the_press():
    from services.telegram_bot_service import _acts_on_this_server

    assert _acts_on_this_server("ord_ok:abc")


def test_a_non_owner_confirm_answers_the_callback_once(bot):
    token = _token(_command(bot, "/buy SBIN 1"))
    query, _ = _press(bot, f"ord_ok:{token}", OTHER_OWNER)
    assert len(query.answers) == 1


def test_a_non_owner_cancel_does_not_tell_the_chat_the_order_was_cancelled(bot):
    token = _token(_command(bot, "/buy SBIN 1"))
    query, _ = _press(bot, f"ord_no:{token}", OTHER_OWNER)
    assert token in bot.tg._pending_orders
    assert query.edits == []
    assert query.answers == [
        (("This order was not placed from your account.",), {"show_alert": True})
    ]


# ---------------------------------------------------------------------------
# The send path
# ---------------------------------------------------------------------------


def test_a_placed_order_reports_its_id_and_mode(bot):
    bot.state.analyze = False
    token = _token(_command(bot, "/buy SBIN 2 812.5"))
    _, tgbot = _press(bot, f"ord_ok:{token}")
    ((chat, text),) = tgbot.sent
    assert chat == CHAT
    assert text.startswith("Order sent (Live)")
    assert "BUY 2 SBIN NSE MIS LIMIT at 812.5" in text
    assert "Order ID: 250101000000123" in text


def test_a_sandbox_order_says_sandbox(bot):
    bot.state.analyze = True
    token = _token(_command(bot, "/buy SBIN 2"))
    _, tgbot = _press(bot, f"ord_ok:{token}")
    assert tgbot.sent[0][1].startswith("Order sent (Sandbox)")


def test_a_success_without_an_order_id_says_so_plainly(bot):
    bot.client.reply = {"status": "success"}
    token = _token(_command(bot, "/buy SBIN 1"))
    _, tgbot = _press(bot, f"ord_ok:{token}")
    assert "Order ID: n/a" in tgbot.sent[0][1]


def test_a_refused_order_shows_the_platforms_reason(bot):
    bot.client.reply = {"status": "error", "message": "Insufficient funds"}
    token = _token(_command(bot, "/buy SBIN 1"))
    _, tgbot = _press(bot, f"ord_ok:{token}")
    text = tgbot.sent[0][1]
    assert text.startswith("Order not placed (Sandbox)")
    assert "Insufficient funds" in text
    assert "Order ID" not in text
    _assert_plain(text)


@pytest.mark.parametrize("reply", [None, {}, {"status": "error"}])
def test_an_empty_or_reasonless_reply_reads_as_not_placed(bot, reply):
    bot.client.reply = reply
    token = _token(_command(bot, "/buy SBIN 1"))
    _, tgbot = _press(bot, f"ord_ok:{token}")
    text = tgbot.sent[0][1]
    assert text.startswith("Order not placed")
    assert "No reply" in text or "No reason given" in text
    _assert_plain(text)


def test_a_raising_placeorder_gives_a_plain_failure_and_leaks_nothing(bot):
    bot.client.reply = RuntimeError("ConnectionResetError: secret-host:5000 api_key=abc")
    token = _token(_command(bot, "/buy SBIN 1"))
    query, tgbot = _press(bot, f"ord_ok:{token}")
    assert len(bot.client.calls) == 1
    ((_, text),) = tgbot.sent
    assert text == "The order could not be sent. Check your orderbook before trying again."
    for edit in query.edits:
        assert "secret-host" not in edit and "api_key" not in edit
    _assert_plain(text)
    # The failed order is used up: a second press does not retry it.
    _press(bot, f"ord_ok:{token}")
    assert len(bot.client.calls) == 1


def test_no_sdk_client_sends_nothing_and_says_so(bot):
    token = _token(_command(bot, "/buy SBIN 1"))
    bot._get_sdk_client = lambda telegram_id: None  # instance attribute, gone with the fixture
    query, tgbot = _press(bot, f"ord_ok:{token}")
    assert bot.client.calls == []
    assert query.edits == ["Failed to connect to HyperTrade"]
    assert tgbot.sent == []
    assert token not in bot.tg._pending_orders


def test_send_telegram_order_market_has_no_price():
    from services.telegram_bot_service import send_telegram_order

    client = _Client()
    send_telegram_order(client, _order(action="SELL", quantity=3))
    assert client.calls == [
        {
            "strategy": "Telegram",
            "symbol": "SBIN",
            "action": "SELL",
            "exchange": "NSE",
            "price_type": "MARKET",
            "product": "MIS",
            "quantity": 3,
        }
    ]
