"""One answer per cause when an /api/v1 call is refused for its API key.

Every service refuses a call it cannot pair with a broker token with the same
403, worded as a bad key ("Invalid openalgo apikey"), whether the key is
unknown or the key is fine and no broker is logged in (a fresh install, the
daily ~3 AM IST logout, a sign-out). A trader, or an AI client acting for one,
then goes looking for a wrong key that was never wrong.

Rather than change the forty-odd services that build that reply, one
``after_request`` hook on the /api/v1 blueprint rewords it: the status stays
403, and the message says which of the two it is. Only a 403 JSON reply whose
whole message is the bad-key sentence is touched, so every other answer,
including every answer with a broker logged in, is unchanged.
"""

from __future__ import annotations

import json
import re

from flask import Response, request

from utils.logging import get_logger

logger = get_logger(__name__)

INVALID_API_KEY_MESSAGE = (
    "Invalid API key. Copy the key again from the API Key page in HyperTrade and try again."
)
NO_BROKER_MESSAGE = (
    "Your API key is valid, but no broker is connected. Sign in to your broker in "
    "HyperTrade (Broker page) and try again. Broker sessions end every day around 3 AM IST."
)

# "Invalid openalgo apikey", "Invalid API key", and the same sentence with
# another product name in it: the whole message, nothing longer.
_BAD_KEY = re.compile(r"invalid\s+(?:\w+\s+)?api\s*key\.?", re.IGNORECASE)


def _request_api_key() -> str | None:
    """The API key the request carried, where the endpoints and the device gate read it."""
    body = request.get_json(silent=True)
    if isinstance(body, dict) and isinstance(body.get("apikey"), str) and body["apikey"]:
        return body["apikey"]
    return request.args.get("apikey") or request.headers.get("X-API-KEY") or None


def reword_api_key_refusal(response: Response) -> Response:
    """Say "no broker connected" for a valid key, and "Invalid API key" otherwise."""
    if response.status_code != 403 or not response.is_json or response.is_streamed:
        return response
    body = response.get_json(silent=True)
    if not isinstance(body, dict):
        return response
    message = body.get("message")
    if not isinstance(message, str) or not _BAD_KEY.fullmatch(message.strip()):
        return response
    try:
        from database.auth_db import verify_api_key

        api_key = _request_api_key()
        # Cached either way (and an unknown key is not tracked twice: the
        # invalid-key cache answers first), so this costs no Argon2 run.
        valid = bool(api_key) and verify_api_key(api_key) is not None
    except Exception:
        logger.exception("Could not tell a bad API key from a missing broker session")
        return response
    body["message"] = NO_BROKER_MESSAGE if valid else INVALID_API_KEY_MESSAGE
    response.set_data(json.dumps(body))
    return response
