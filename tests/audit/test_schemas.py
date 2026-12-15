"""Every schema the audit sends to Claude must be one structured outputs accept: each object node is fully specified, with
its properties, its required keys and no additional properties, so no free-form object can return. Each must also fit the
size budget below: the API refuses a schema whose compiled grammar is too large, and the scripted tests never reach it."""

import json

from hypertrial.agent_claude import _supported_schema
from hypertrial.audit import chat, ivl, scl


def _schemas() -> dict[str, dict]:
    return {
        f"{module.__name__}.{name}": value
        for module in (chat, ivl, scl)
        for name, value in vars(module).items()
        if name.endswith("_SCHEMA")
    }


def _objects(node, path):
    """Each object node under a schema, with its path."""
    if isinstance(node, dict):
        kind = node.get("type")
        if kind == "object" or (isinstance(kind, list) and "object" in kind):
            yield path, node
        for key, value in node.items():
            yield from _objects(value, f"{path}/{key}")
    elif isinstance(node, list):
        for index, value in enumerate(node):
            yield from _objects(value, f"{path}/{index}")


def test_every_schema_sent_to_claude_fully_specifies_each_object():
    schemas = _schemas()
    assert {
        "hypertrial.audit.ivl.PROPOSE_SCHEMA",
        "hypertrial.audit.chat.CHAT_SCHEMA",
        "hypertrial.audit.scl.REFINE_SCHEMA",
    } <= set(schemas)
    checked = 0
    for name, schema in schemas.items():
        for path, node in _objects(schema, name):
            checked += 1
            assert isinstance(node.get("properties"), dict), f"{path} has no properties"
            assert "required" in node, f"{path} has no required list"
            assert node.get("additionalProperties") is False, f"{path} allows additional properties"
    assert checked >= 30  # the walk reaches the nested objects, not only the roots


# Budgets: the largest schema the live API accepted, PROPOSE_SCHEMA at commit 8798e51, on 2026-12-14 with claude-haiku-5-5. The
# API refused the relation with left and right step lists (11643 characters, 104 units) and the relation with one tagged step
# list (8091 characters, 72 units). A schema over a budget is checked against the live API before the budget is raised.
SIZE_BUDGET = 6649  # characters of the schema as sent
UNITS_BUDGET = (
    60  # properties, enum values, and anyOf branches times the optional properties of their object
)


def _units(node) -> int:
    """What a grammar compiler expands: properties, enum values, and each anyOf branch times the optional properties."""
    if isinstance(node, list):
        return sum(_units(item) for item in node)
    if not isinstance(node, dict):
        return 0
    props = node.get("properties", {})
    optional = len(props) - len(node.get("required", []))
    children = [*props.values(), *(value for key, value in node.items() if key != "properties")]
    return (
        len(props)
        + len(node.get("enum", []))
        + len(node.get("anyOf", [])) * optional
        + sum(_units(child) for child in children)
    )


def test_every_schema_sent_to_claude_fits_the_budget_the_live_api_accepted():
    for name, schema in _schemas().items():
        sent = _supported_schema(schema)
        size = len(json.dumps(sent))
        assert size <= SIZE_BUDGET, f"{name} is {size} characters, over the budget of {SIZE_BUDGET}"
        assert _units(sent) <= UNITS_BUDGET, (
            f"{name} has {_units(sent)} grammar units, over {UNITS_BUDGET}"
        )
