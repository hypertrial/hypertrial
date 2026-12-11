"""Dollar cost of one Claude API call, at the pinned rates of each Claude 5.5 model."""

# Source: Haiku 5.5 from the claude-api skill, shared/models.md, read 2026-12-09; Sonnet and Opus 5.5 from the project spec.
# USD per 1M tokens, input and output. Hypertrial sends no cache_control, so cache tokens must be absent or zero
# (they would be priced differently). Haiku 5.5 is priced higher for a prompt over CLAUDE_LONG_PROMPT_TOKENS.
# Units are twentieths of a microdollar: USD per 1M tokens times 20 is units per token.
UNITS_PER_DOLLAR = 20_000_000
CLAUDE_LONG_PROMPT_TOKENS = 100_000
CLAUDE_MAX_PROMPT_TOKENS = 1_000_000  # the context window: no call can send a longer prompt
# model: ((input, output) units per token up to the long-prompt threshold, the same beyond it)
_RATES: dict[str, tuple[tuple[int, int], tuple[int, int]]] = {
    "claude-haiku-5-5": ((2, 10), (10, 50)),  # $0.10/$0.50, then $0.50/$2.50
    "claude-sonnet-5-5": ((40, 200), (40, 200)),  # $2/$10
    "claude-opus-5-5": ((80, 400), (80, 400)),  # $4/$20
}


def _count(value: object) -> int:
    if type(value) is not int or value < 0:
        raise ValueError("usage is missing or malformed")
    return value


def claude_units(model: str, usage: dict) -> int:
    """Return the call's cost in twentieths of a microdollar; malformed or cached usage fails closed."""
    if model not in _RATES:
        raise ValueError(f"unsupported Claude model: {model}")
    try:
        prompt = _count(usage["input_tokens"])
        output = _count(usage["output_tokens"])
        cache = (usage.get("cache_creation_input_tokens"), usage.get("cache_read_input_tokens"))
    except (KeyError, TypeError) as exc:
        raise ValueError("usage is missing or malformed") from exc
    if not all(value is None or (type(value) is int and value == 0) for value in cache):
        raise ValueError("usage has cache tokens, which are not priced")
    short, long = _RATES[model]
    (prompt_rate, output_rate) = short if prompt <= CLAUDE_LONG_PROMPT_TOKENS else long
    return prompt * prompt_rate + output * output_rate


def claude_worst_case_units(
    model: str, prompt_tokens_upper_bound: int, max_output_tokens: int
) -> int:
    """Return the most one call can cost: a prompt of at most the bound, capped at the context window, and the output limit."""
    return claude_units(
        model,
        {
            "input_tokens": min(prompt_tokens_upper_bound, CLAUDE_MAX_PROMPT_TOKENS),
            "output_tokens": max_output_tokens,
        },
    )
