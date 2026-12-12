import pytest

from hypertrial import pricing

HAIKU = "claude-haiku-5-5"
SONNET = "claude-sonnet-5-5"
OPUS = "claude-opus-5-5"


def dollars(model, usage):
    return pricing.claude_units(model, usage) / pricing.UNITS_PER_DOLLAR


def claude(input_tokens=0, output=0, **extra):
    return {
        "input_tokens": input_tokens,
        "output_tokens": output,
        "cache_creation_input_tokens": None,
        "cache_read_input_tokens": None,
        **extra,
    }


def test_haiku_rates_per_million_tokens_at_the_short_prompt_tier():
    assert dollars(HAIKU, claude(input_tokens=100_000)) == pytest.approx(0.01)
    assert dollars(HAIKU, claude(output=1_000_000)) == pytest.approx(0.50)
    assert dollars(HAIKU, claude(input_tokens=100_000, output=200_000)) == pytest.approx(
        0.01 + 0.10
    )


def test_haiku_prompt_at_exactly_100k_tokens_uses_the_short_tier():
    assert pricing.claude_units(HAIKU, claude(input_tokens=100_000, output=1)) == 100_000 * 2 + 10
    assert dollars(HAIKU, claude(input_tokens=100_000)) == pytest.approx(0.01)


def test_haiku_prompt_above_100k_tokens_uses_the_long_tier():
    assert dollars(HAIKU, claude(input_tokens=100_001)) == pytest.approx(100_001 * 0.50 / 1e6)
    assert dollars(HAIKU, claude(input_tokens=1_000_000)) == pytest.approx(0.50)
    assert dollars(HAIKU, claude(input_tokens=1_000_000, output=1_000_000)) == pytest.approx(
        0.50 + 2.50
    )


@pytest.mark.parametrize("input_tokens", [1, 100_000, 100_001, 1_000_000])
def test_sonnet_and_opus_are_flat_rate_at_every_prompt_size(input_tokens):
    assert dollars(SONNET, claude(input_tokens=input_tokens)) == pytest.approx(
        input_tokens * 2 / 1e6
    )
    assert dollars(SONNET, claude(output=1_000_000)) == pytest.approx(10.0)
    assert dollars(OPUS, claude(input_tokens=input_tokens)) == pytest.approx(input_tokens * 4 / 1e6)
    assert dollars(OPUS, claude(output=1_000_000)) == pytest.approx(20.0)


def test_claude_units_are_twentieths_of_a_microdollar():
    assert pricing.claude_units(HAIKU, claude(input_tokens=1, output=1)) == 2 + 10
    assert pricing.claude_units(SONNET, claude(input_tokens=1, output=1)) == 40 + 200
    assert pricing.claude_units(OPUS, claude(input_tokens=1, output=1)) == 80 + 400
    assert pricing.claude_units(HAIKU, claude()) == 0


def test_an_unknown_model_is_refused():
    with pytest.raises(ValueError, match="unsupported Claude model"):
        pricing.claude_units("claude-sonnet-5", claude(input_tokens=1, output=1))


def test_worst_case_is_the_call_at_the_context_window_bound():
    worst = pricing.claude_worst_case_units(HAIKU, 10**12, 128000)
    assert worst == pricing.claude_units(HAIKU, claude(input_tokens=1_000_000, output=128000))
    assert pricing.claude_worst_case_units(HAIKU, 1000, 500) == pricing.claude_units(
        HAIKU, claude(input_tokens=1000, output=500)
    )


@pytest.mark.parametrize(
    "value",
    [
        None,
        [3, 4],
        {},
        {"input_tokens": 1},
        {"output_tokens": 1},
        {"input_tokens": "1", "output_tokens": 1},
        {"input_tokens": True, "output_tokens": 1},
        {"input_tokens": 1, "output_tokens": 1.0},
        {"input_tokens": -1, "output_tokens": 1},
        {"input_tokens": 1, "output_tokens": -1},
    ],
)
def test_claude_malformed_usage_fails_closed(value):
    with pytest.raises(ValueError, match="missing or malformed"):
        pricing.claude_units(HAIKU, value)


@pytest.mark.parametrize("field", ["cache_creation_input_tokens", "cache_read_input_tokens"])
@pytest.mark.parametrize("value", [1, "0", 0.0, True])
def test_claude_cache_tokens_fail_closed_unless_absent_null_or_zero(field, value):
    with pytest.raises(ValueError, match="cache tokens"):
        pricing.claude_units(HAIKU, claude(input_tokens=1, output=1, **{field: value}))


def test_claude_usage_without_cache_fields_is_accepted():
    assert pricing.claude_units(HAIKU, {"input_tokens": 1, "output_tokens": 1}) == 12
    assert (
        pricing.claude_units(HAIKU, claude(input_tokens=1, output=1, cache_read_input_tokens=0))
        == 12
    )
