"""Demo's funds: a fixed balance, as nothing real is traded."""


def get_margin_data(auth_token: str | None = None) -> dict[str, str]:
    """The funds screen's figures. Sandbox mode keeps the real balance."""
    return {
        "availablecash": "1000000.00",
        "collateral": "0.00",
        "m2munrealized": "0.00",
        "m2mrealized": "0.00",
        "utiliseddebits": "0.00",
    }
