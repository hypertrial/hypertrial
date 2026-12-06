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
