"""Every schema the audit sends to Claude must be one structured outputs accept: each object node is fully specified, with
its properties, its required keys and no additional properties, so no free-form object can return."""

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
    assert {"hypertrial.audit.ivl.PROPOSE_SCHEMA", "hypertrial.audit.chat.CHAT_SCHEMA"} <= set(
        schemas
    )
    checked = 0
    for name, schema in schemas.items():
        for path, node in _objects(schema, name):
            checked += 1
            assert isinstance(node.get("properties"), dict), f"{path} has no properties"
            assert "required" in node, f"{path} has no required list"
            assert node.get("additionalProperties") is False, f"{path} allows additional properties"
    assert checked >= 30  # the walk reaches the nested objects, not only the roots
