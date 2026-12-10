"""Demo's sign-in: a fresh random token, with no account behind it."""

import secrets


def authenticate_broker(code: str | None = None) -> tuple[str | None, str | None]:
    """Return a token for a Demo session.

    Args:
        code: Unused; Demo has no broker site to answer with one.

    Returns:
        tuple: ``(token, None)``. A new token each login, so storing it is a
        real change and the old session's feed is torn down correctly.
    """
    return f"demo:{secrets.token_urlsafe(24)}", None
