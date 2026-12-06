"""Dollar cost of one Responses API call, and token totals of Codex turns, for the local analysis."""

# Source: openai.com API pricing for GPT-6.1 Terra, read 2026-11-30. USD per 1M tokens.
# Reasoning tokens are billed inside output_tokens.
UNITS_PER_DOLLAR = 20_000_000


def _count(value: object) -> int:
    if type(value) is not int or value < 0:
        raise ValueError("usage is missing or malformed")
    return value


def units(usage: dict) -> int:
    """Return cost in twentieths of a microdollar; malformed usage fails closed."""
    try:
        total = _count(usage["input_tokens"])
        cached = _count(usage["input_tokens_details"]["cached_tokens"])
        output = _count(usage["output_tokens"])
    except (KeyError, TypeError) as exc:
        raise ValueError("usage is missing or malformed") from exc
    if cached > total:
        raise ValueError("usage is missing or malformed")
    return (total - cached) * 20 + cached + output * 100


def cost(usage: dict) -> float:
    """Return the dollar cost of a Responses API usage object."""
    return units(usage) / UNITS_PER_DOLLAR


def tokens(usage: dict) -> int:
    """Return input plus output tokens of a Codex turn usage object; malformed usage fails closed."""
    try:
        return _count(usage["input_tokens"]) + _count(usage["output_tokens"])
    except (KeyError, TypeError) as exc:
        raise ValueError("usage is missing or malformed") from exc
