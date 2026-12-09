"""Dollar cost of one Responses or Claude API call, and token totals of Codex turns, for the local analysis."""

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


# Source: claude-api skill, shared/models.md (Claude Haiku 5.5) read 2026-12-09. USD per 1M tokens; the prompt is
# input_tokens. Mentat sends no cache_control, so cache tokens must be absent or zero (they would be priced differently).
CLAUDE_LONG_PROMPT_TOKENS = 100_000


def claude_units(usage: dict) -> int:
    """Return Claude Haiku 5.5 cost in twentieths of a microdollar; malformed or cached usage fails closed."""
    try:
        prompt = _count(usage["input_tokens"])
        output = _count(usage["output_tokens"])
        cache = (usage.get("cache_creation_input_tokens"), usage.get("cache_read_input_tokens"))
    except (KeyError, TypeError) as exc:
        raise ValueError("usage is missing or malformed") from exc
    if not all(value is None or (type(value) is int and value == 0) for value in cache):
        raise ValueError("usage has cache tokens, which are not priced")
    if prompt <= CLAUDE_LONG_PROMPT_TOKENS:
        return prompt * 2 + output * 10
    return prompt * 10 + output * 50


def claude_cost(usage: dict) -> float:
    """Return the dollar cost of a Claude Messages API usage object."""
    return claude_units(usage) / UNITS_PER_DOLLAR


CLAUDE_MAX_PROMPT_TOKENS = 1_000_000  # the context window: no call can send a longer prompt


def claude_worst_case_units(max_output_tokens: int) -> int:
    """Return the largest cost of one Claude call: the full context window and the output limit, at the long-prompt rates."""
    return claude_units({"input_tokens": CLAUDE_MAX_PROMPT_TOKENS, "output_tokens": max_output_tokens})


def tokens(usage: dict) -> int:
    """Return input plus output tokens of a Codex turn usage object; malformed usage fails closed."""
    try:
        return _count(usage["input_tokens"]) + _count(usage["output_tokens"])
    except (KeyError, TypeError) as exc:
        raise ValueError("usage is missing or malformed") from exc
