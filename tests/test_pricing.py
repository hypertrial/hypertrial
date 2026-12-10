import pytest

from mentat import pricing


def usage(input_tokens=0, cached=0, output=0):
    return {"input_tokens": input_tokens, "input_tokens_details": {"cached_tokens": cached},
            "output_tokens": output}


def test_rates_per_million_tokens():
    assert pricing.cost(usage(input_tokens=1_000_000)) == pytest.approx(1.00)
    assert pricing.cost(usage(input_tokens=1_000_000, cached=1_000_000)) == pytest.approx(0.05)
    assert pricing.cost(usage(output=1_000_000)) == pytest.approx(5.00)


def test_uncached_input_excludes_cached_tokens():
    assert pricing.cost(usage(input_tokens=1_000_000, cached=400_000, output=200_000)) == pytest.approx(
        0.6 * 1.00 + 0.4 * 0.05 + 0.2 * 5.00)


def test_empty_usage_costs_nothing():
    assert pricing.cost(usage()) == 0


@pytest.mark.parametrize("value", [
    None,
    {},
    {"input_tokens": 1, "output_tokens": 1},
    {"input_tokens": "1", "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 1},
    {"input_tokens": True, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 1},
    {"input_tokens": -1, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 1},
    {"input_tokens": 1, "input_tokens_details": {"cached_tokens": 2}, "output_tokens": 1},
    {"input_tokens": 1, "input_tokens_details": None, "output_tokens": 1},
])
def test_missing_or_malformed_usage_fails_closed(value):
    with pytest.raises(ValueError, match="missing or malformed"):
        pricing.cost(value)


CODEX_USAGE = {"input_tokens": 18415, "cached_input_tokens": 0, "cache_write_input_tokens": 0,
               "output_tokens": 5, "reasoning_output_tokens": 0}


def test_codex_tokens_are_input_plus_output():
    assert pricing.tokens(CODEX_USAGE) == 18420


def test_only_input_and_output_tokens_are_required():
    assert pricing.tokens({"input_tokens": 3, "output_tokens": 4}) == 7


@pytest.mark.parametrize("value", [
    None,
    [18415, 5],
    {},
    {"input_tokens": 1},
    {"output_tokens": 1},
    {"input_tokens": "1", "output_tokens": 1},
    {"input_tokens": 1, "output_tokens": 1.0},
    {"input_tokens": True, "output_tokens": 1},
    {"input_tokens": 1, "output_tokens": False},
    {"input_tokens": -1, "output_tokens": 1},
    {"input_tokens": 1, "output_tokens": -1},
])
def test_missing_or_malformed_codex_tokens_fail_closed(value):
    with pytest.raises(ValueError, match="missing or malformed"):
        pricing.tokens(value)


def claude(input_tokens=0, output=0, **extra):
    return {"input_tokens": input_tokens, "output_tokens": output, "cache_creation_input_tokens": None,
            "cache_read_input_tokens": None, **extra}


def test_claude_rates_per_million_tokens_at_the_short_prompt_tier():
    assert pricing.claude_cost(claude(input_tokens=100_000)) == pytest.approx(0.01)
    assert pricing.claude_cost(claude(output=1_000_000)) == pytest.approx(0.50)
    assert pricing.claude_cost(claude(input_tokens=100_000, output=200_000)) == pytest.approx(0.01 + 0.10)


def test_claude_prompt_at_exactly_100k_tokens_uses_the_short_tier():
    assert pricing.claude_units(claude(input_tokens=100_000, output=1)) == 100_000 * 2 + 10
    assert pricing.claude_cost(claude(input_tokens=100_000)) == pytest.approx(0.01)


def test_claude_prompt_above_100k_tokens_uses_the_long_tier():
    assert pricing.claude_cost(claude(input_tokens=100_001)) == pytest.approx(100_001 * 0.50 / 1e6)
    assert pricing.claude_cost(claude(input_tokens=1_000_000)) == pytest.approx(0.50)
    assert pricing.claude_cost(claude(input_tokens=1_000_000, output=1_000_000)) == pytest.approx(0.50 + 2.50)


def test_claude_units_are_twentieths_of_a_microdollar():
    assert pricing.claude_units(claude(input_tokens=1, output=1)) == 2 + 10
    assert pricing.claude_units(claude()) == 0


@pytest.mark.parametrize("value", [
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
])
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
