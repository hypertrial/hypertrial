import pytest

from hypertrial import pricing


def dollars(usage):
    return pricing.claude_units(usage) / pricing.UNITS_PER_DOLLAR


def claude(input_tokens=0, output=0, **extra):
    return {
        "input_tokens": input_tokens,
        "output_tokens": output,
        "cache_creation_input_tokens": None,
        "cache_read_input_tokens": None,
        **extra,
    }


def test_claude_rates_per_million_tokens_at_the_short_prompt_tier():
    assert dollars(claude(input_tokens=100_000)) == pytest.approx(0.01)
    assert dollars(claude(output=1_000_000)) == pytest.approx(0.50)
    assert dollars(claude(input_tokens=100_000, output=200_000)) == pytest.approx(0.01 + 0.10)


def test_claude_prompt_at_exactly_100k_tokens_uses_the_short_tier():
    assert pricing.claude_units(claude(input_tokens=100_000, output=1)) == 100_000 * 2 + 10
    assert dollars(claude(input_tokens=100_000)) == pytest.approx(0.01)


def test_claude_prompt_above_100k_tokens_uses_the_long_tier():
    assert dollars(claude(input_tokens=100_001)) == pytest.approx(100_001 * 0.50 / 1e6)
    assert dollars(claude(input_tokens=1_000_000)) == pytest.approx(0.50)
    assert dollars(claude(input_tokens=1_000_000, output=1_000_000)) == pytest.approx(0.50 + 2.50)


def test_claude_units_are_twentieths_of_a_microdollar():
    assert pricing.claude_units(claude(input_tokens=1, output=1)) == 2 + 10
    assert pricing.claude_units(claude()) == 0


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
        pricing.claude_units(value)


@pytest.mark.parametrize("field", ["cache_creation_input_tokens", "cache_read_input_tokens"])
@pytest.mark.parametrize("value", [1, "0", 0.0, True])
def test_claude_cache_tokens_fail_closed_unless_absent_null_or_zero(field, value):
    with pytest.raises(ValueError, match="cache tokens"):
        pricing.claude_units(claude(input_tokens=1, output=1, **{field: value}))


def test_claude_usage_without_cache_fields_is_accepted():
    assert pricing.claude_units({"input_tokens": 1, "output_tokens": 1}) == 12
    assert pricing.claude_units(claude(input_tokens=1, output=1, cache_read_input_tokens=0)) == 12
