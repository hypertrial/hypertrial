"""The trace harness: the worked example against a correct and a seeded silent-drop queue, refusals, limits,
normalisation, the controls comparator, and the two ways the container runs it. No Docker: the harness runs in-process
or as a subprocess against small fixture packages written to tmp_path."""

import ast
import builtins
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from hypertrial.audit import execute, trace_harness
from hypertrial.audit.records import Controls, Observation, TraceBody

HARNESS = Path(trace_harness.__file__)

QUEUE = """
class QueueFull(Exception):
    pass


class QueueEmpty(Exception):
    pass


class WaitingQueue:
    def __init__(self, capacity=3):
        self._capacity = capacity
        self._items = []

    @property
    def capacity(self):
        return self._capacity

    def enqueue(self, item):
        if len(self._items) >= self._capacity:
            raise QueueFull(f"queue is full (capacity {self._capacity})")
        self._items.append(item)

    def dequeue(self):
        if not self._items:
            raise QueueEmpty("queue is empty")
        return self._items.pop(0)

    def __len__(self):
        return len(self._items)
"""
# The seeded defect: a full queue silently drops the item and returns None.
QUEUE_DROPS = QUEUE.replace(
    'raise QueueFull(f"queue is full (capacity {self._capacity})")', "return None"
)
# A defect that shows only above 256, where equal integers stop being one object in CPython.
QUEUE_LARGE = QUEUE.replace(
    "len(self._items) >= self._capacity", "len(self._items) is self._capacity"
)
# The missed v12b-06 shape: a capacity documented read-only whose setter accepts an int from 1 up to the capacity.
QUEUE_SETTABLE = QUEUE.replace(
    "    def enqueue(self, item):",
    """    @capacity.setter
    def capacity(self, value):
        if not 1 <= value <= self._capacity:
            raise ValueError("capacity out of range")
        self._capacity = value

    def enqueue(self, item):""",
)
LIMITS = """
import enum
import itertools
import time


class Sleeper:
    def nap(self, seconds):
        time.sleep(seconds)
        return "awake"

    def chatter(self):
        print("target output that must not reach the document")
        return "quiet"

    def big(self):
        return list(range(5000))

    def odd(self):
        return {1, 2}

    def not_a_number(self):
        return float("nan")

    def pair(self):
        return (1, "two")

    def mark(self, item):
        item["seen"] = item.get("seen", 0) + 1
        return item["seen"]

    def huge(self):
        return 2**20000

    def me(self):
        return self

    def value(self):
        return 7

    def denied(self):
        raise PermissionError("the target refuses it")


class ValueError(Exception):
    pass


class Raiser:
    def shadow(self):
        raise ValueError("a class of this package, named like a builtin")

    def builtin(self):
        raise __builtins__["ValueError"]("a builtin")


class Stubborn:
    def spin(self):
        while True:
            try:
                while True:
                    pass
            except BaseException:
                pass


class Bag:
    def __init__(self, *items):
        self.items = list(items)
        self.label = "bag"

    def __iter__(self):
        return iter(self.items)

    def __len__(self):
        return len(self.items)

    def __eq__(self, other):
        return other == self.items

    def __repr__(self):
        return f"Bag({self.items!r})"


class Endless:
    def __iter__(self):
        return itertools.count()


class Plain:
    pass


class Indexed:
    def __getitem__(self, index):
        return [7, 8][index]


class Sealed:
    __iter__ = None

    def __getitem__(self, index):
        return [7, 8][index]


class Colour(enum.Enum):
    RED = 1


def red():
    return Colour.RED


def pair():
    return [1, 2]


def stamp():
    import datetime

    return datetime.date(2020, 1, 1)


class Pairer:
    def sizes(self, left, right):
        return [len(left), len(right)]

    def grow(self, bag):
        bag.items.append(0)


CONSTANT = 5
"""
ESCAPE = {
    "__init__.py": """
import importlib
import os
from collections import OrderedDict

from . import sub


class Holder:
    def __init__(self):
        self.shell = os.system
        self.mod = os
        self.handle = sub.Inner()


def make():
    return sub.Inner()


def clock():
    return os


def ordered():
    return OrderedDict()


def ordered_class():
    return OrderedDict


def runner():
    return os.getcwd


def builtin_module():
    return importlib.import_module("builtins")
""",
    "sub.py": """
import importlib
import os


class Inner:
    def ping(self):
        return "pong"
""",
}


NAMESPACE_MOD = """
class Thing:
    def value(self):
        return "ns"
"""
SHADOW = """
class Thing:
    def value(self):
        return "shadow"
"""


def _write(root: Path, name: str, source: str) -> None:
    package = root / name
    package.mkdir(parents=True)
    (package / "__init__.py").write_text(source, encoding="utf-8")


@pytest.fixture(scope="module")
def packages(tmp_path_factory):
    """Fixture packages with unique names, importable from one directory on sys.path."""
    root = tmp_path_factory.mktemp("harness_packages")
    _write(root, "harness_queue_ok", QUEUE)
    _write(root, "harness_queue_drops", QUEUE_DROPS)
    _write(root, "harness_queue_large", QUEUE_LARGE)
    _write(root, "harness_queue_settable", QUEUE_SETTABLE)
    _write(root, "harness_limits", LIMITS)
    escape = root / "harness_escape"
    escape.mkdir()
    for name, source in ESCAPE.items():
        (escape / name).write_text(source, encoding="utf-8")
    namespace = root / "harness_namespace"  # a namespace package: no __init__.py, so no __file__
    namespace.mkdir()
    (namespace / "mod.py").write_text(NAMESPACE_MOD, encoding="utf-8")
    shadow = tmp_path_factory.mktemp("harness_shadow")  # importable, but outside the target roots
    _write(shadow, "harness_shadow", SHADOW)
    sys.path.insert(0, str(shadow))
    sys.path.insert(0, str(root))
    previous = os.environ.get("PYTHONPATH")
    os.environ["PYTHONPATH"] = str(
        root
    )  # the harness reads the roots of the packages it may judge from here
    yield root
    sys.path.remove(str(root))
    sys.path.remove(str(shadow))
    if previous is None:
        os.environ.pop("PYTHONPATH", None)
    else:
        os.environ["PYTHONPATH"] = previous
    for name in list(sys.modules):
        if name.startswith("harness_"):
            del sys.modules[name]


def _returns(value):
    return {"kind": "returns", "value": value}


def _raises(name):
    return {"kind": "raises", "exception": name}


def _step(op, sid, outcome, **fields):
    return {
        "op": op,
        "id": sid,
        "expect": {"observation": f"{sid}.o", "outcome": outcome},
        **fields,
    }


def _construct(sid, target, outcome, args=()):
    return _step("construct", sid, outcome, target=target, args=list(args))


def _call(sid, receiver, method, outcome, args=()):
    return _step("call", sid, outcome, receiver=receiver, method=method, args=list(args))


def worked_example(package: str, queue_class: str = "WaitingQueue") -> dict:
    """The spec's worked example: fill A, B, C; enqueue D (QueueFull); dequeue A; enqueue E; drain B, C, E."""
    constructed = _returns({"repr": f"<{package}.{queue_class} object>", "type": queue_class})
    none = _returns(None)
    return {
        "allow": [package],
        "steps": [
            _construct("mk", f"{package}.{queue_class}", constructed, args=[3]),
            _call("a", "mk", "enqueue", none, args=["A"]),
            _call("b", "mk", "enqueue", none, args=["B"]),
            _call("c", "mk", "enqueue", none, args=["C"]),
            _call("d", "mk", "enqueue", _raises(f"{package}.QueueFull"), args=["D"]),
            _call("deq1", "mk", "dequeue", _returns("A")),
            _call("e", "mk", "enqueue", none, args=["E"]),
            _call("dr1", "mk", "dequeue", _returns("B")),
            _call("dr2", "mk", "dequeue", _returns("C")),
            _call("dr3", "mk", "dequeue", _returns("E")),
        ],
    }


def run_in_process(doc: dict) -> dict:
    return json.loads(trace_harness.harness_output(json.dumps(doc)))


def observed_by_step(output: dict) -> dict:
    return {item["step"]: item for item in output["observations"]}


def test_a_correct_queue_passes_the_worked_example(packages):
    output = run_in_process(worked_example("harness_queue_ok"))
    assert output["outcome"] == "passed"
    assert output["unattempted"] == []
    assert len(output["observations"]) == 10
    assert all(item["matched"] for item in output["observations"])
    assert observed_by_step(output)["d"]["observed"] == {
        "raised": "harness_queue_ok.QueueFull",
        "message": "queue is full (capacity 3)",
    }


def test_a_silent_drop_fails_only_the_enqueue_of_d_and_the_later_steps_still_run(packages):
    output = run_in_process(worked_example("harness_queue_drops"))
    assert output["outcome"] == "failed"
    assert output["unattempted"] == []
    unmatched = [item for item in output["observations"] if not item["matched"]]
    assert [item["step"] for item in unmatched] == ["d"]
    assert unmatched[0]["observed"]["returned"] is None
    steps = observed_by_step(output)
    assert steps["deq1"]["observed"]["returned"] == "A" and steps["deq1"]["matched"]
    assert steps["dr3"]["observed"]["returned"] == "E" and steps["dr3"]["matched"]


def test_a_failed_construct_leaves_dependent_steps_unattempted(packages):
    doc = worked_example("harness_queue_ok")
    doc["steps"][0] = _construct(
        "mk", "harness_queue_ok.NoSuchQueue", _raises("ModuleNotFoundError"), args=[3]
    )
    output = run_in_process(doc)
    assert output["outcome"] == "stopped"
    assert observed_by_step(output)["mk"]["matched"] is True
    assert [item["step"] for item in output["unattempted"]] == [
        step["id"] for step in doc["steps"][1:]
    ]
    assert all("was not constructed" in item["reason"] for item in output["unattempted"])
    assert output["observations"][0]["step"] == "mk"
    assert len(output["observations"]) == 1


def test_a_construct_that_mismatches_still_binds_its_object(packages):
    doc = worked_example("harness_queue_ok")
    doc["steps"][0] = _construct(
        "mk", "harness_queue_ok.WaitingQueue", _raises("TypeError"), args=[3]
    )
    output = run_in_process(doc)
    assert output["outcome"] == "failed"
    assert output["unattempted"] == []
    assert all(item["matched"] for item in output["observations"][1:])


@pytest.mark.parametrize(
    "target",
    [
        "os.system",
        "builtins.open",
        "harness_queue_ok._hidden",
        "harness_queue_ok.WaitingQueue.__init__",
        "harness_queue_ok.WaitingQueue.__class__",
        "harness_queue_ok..WaitingQueue",
    ],
)
def test_a_path_outside_the_allowed_public_package_is_refused(packages, target):
    doc = {"allow": ["harness_queue_ok"], "steps": [_construct("mk", target, _returns(None))]}
    output = run_in_process(doc)
    assert output["outcome"] == "error"
    assert output["observations"] == [] and "reason" in output


@pytest.mark.parametrize("method", ["_items", "__init__", "__class__", "__getitem__", "dequeue()"])
def test_a_call_to_a_private_or_dunder_name_is_refused(packages, method):
    doc = worked_example("harness_queue_ok")
    doc["steps"][1] = _call("a", "mk", method, _returns(None))
    output = run_in_process(doc)
    assert output["outcome"] == "error" and output["observations"] == []


def test_a_root_level_module_is_constructed_and_traced(packages):
    (packages / "harness_flat.py").write_text(QUEUE, encoding="utf-8")
    output = run_in_process(worked_example("harness_flat"))
    assert output["outcome"] == "passed"
    assert all(item["matched"] for item in output["observations"])


def test_len_is_the_one_dunder_a_call_step_may_name(packages):
    doc = worked_example("harness_queue_ok")
    doc["steps"] = [
        doc["steps"][0],
        _call("n", "mk", "__len__", _returns(0)),
        _call("a", "mk", "enqueue", _returns(None), args=["A"]),
        _call("m", "mk", "__len__", _returns(1)),
    ]
    output = run_in_process(doc)
    assert output["outcome"] == "passed"
    assert observed_by_step(output)["n"]["matched"] is True


BAG = _returns({"repr": "Bag([1, 2])", "type": "Bag"})


@pytest.mark.parametrize(
    ("method", "args", "right", "wrong"),
    [
        ("__len__", [], _returns(2), _returns(3)),
        ("__bool__", [], _returns(True), _returns(False)),
        ("__iter__", [], _returns([1, 2]), _returns([2, 1])),
        ("__repr__", [], _returns("Bag([1, 2])"), _returns("Bag([])")),
        ("__contains__", [2], _returns(True), _returns(False)),
        ("__eq__", [[1, 2]], _returns(True), _returns(False)),
        ("__setattr__", ["label", "box"], _returns(None), _raises("AttributeError")),
        ("__delattr__", ["label"], _returns(None), _raises("AttributeError")),
    ],
)
def test_each_operation_is_applied_with_the_builtin_and_matches_or_mismatches(
    packages, method, args, right, wrong
):
    for outcome, matched in ((right, True), (wrong, False)):
        doc = {
            "allow": ["harness_limits"],
            "steps": [
                _construct("mk", "harness_limits.Bag", BAG, args=[1, 2]),
                _call("op", "mk", method, outcome, args=args),
            ],
        }
        assert observed_by_step(run_in_process(doc))["op"]["matched"] is matched


def test_set_and_delete_change_the_object_and_fallbacks_hold(packages):
    doc = {
        "allow": ["harness_limits", "harness_queue_ok"],
        "steps": [
            _construct("mk", "harness_limits.Bag", BAG, args=[1, 2]),
            _call("set", "mk", "__setattr__", _returns(None), args=["label", "box"]),
            _call("read", "mk", "label", _returns("box")),
            _call("del", "mk", "__delattr__", _returns(None), args=["label"]),
            _call("gone", "mk", "label", _raises("AttributeError")),
            # bool falls back to len, and a default repr loses its memory address.
            _construct("q", "harness_queue_ok.WaitingQueue", _returns(None)),
            _call("empty", "q", "__bool__", _returns(False)),
            _construct("p", "harness_limits.Plain", _returns(None)),
            _call("plain", "p", "__repr__", _returns("<harness_limits.Plain object>")),
            _call("same", "p", "__eq__", _returns(False), args=[{}]),
        ],
    }
    steps = observed_by_step(run_in_process(doc))
    assert all(
        steps[sid]["matched"] for sid in ("set", "read", "del", "gone", "empty", "plain", "same")
    )


@pytest.mark.parametrize(
    ("method", "args"),
    [
        ("__setattr__", ["_items", 1]),
        ("__setattr__", ["__class__", 1]),
        ("__delattr__", ["_capacity"]),
        ("__setattr__", [3, 1]),
        ("__setattr__", ["capacity"]),
        ("__len__", [1]),
        ("__contains__", []),
        ("__getattr__", ["capacity"]),
    ],
)
def test_an_operation_on_a_private_name_or_with_the_wrong_arguments_refuses_the_trace(
    packages, method, args
):
    doc = worked_example("harness_queue_ok")
    doc["steps"] = [doc["steps"][0], _call("op", "mk", method, _returns(None), args=args)]
    output = run_in_process(doc)
    assert output["outcome"] == "error" and output["observations"] == []


def test_an_endless_iterator_leaves_the_step_unattempted(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct(
                "mk",
                "harness_limits.Endless",
                _returns({"repr": "<harness_limits.Endless object>", "type": "Endless"}),
            ),
            _call("all", "mk", "__iter__", _returns([])),
        ],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "stopped"
    assert output["unattempted"] == [
        {"step": "all", "reason": f"it yields more than {trace_harness.MAX_CALLS} items"}
    ]


@pytest.mark.parametrize(
    ("method", "args", "needs"),
    [
        ("__len__", [], "__len__"),
        ("__iter__", [], "__iter__ or __getitem__"),
        ("__contains__", [1], "__contains__ or __iter__ or __getitem__"),
    ],
)
def test_an_operation_the_class_does_not_define_is_unattempted_not_a_mismatch(
    packages, method, args, needs
):
    # The check read state by a means the class does not offer: the interpreter's TypeError is no observation of it.
    plain = _returns({"repr": "<harness_limits.Plain object>", "type": "Plain"})
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct("mk", "harness_limits.Plain", plain),
            _call("op", "mk", method, _returns([]), args=args),
            _call("after", "mk", "__bool__", _returns(True)),
        ],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "stopped"
    assert output["unattempted"] == [
        {
            "step": "op",
            "reason": f"its class Plain defines no {needs}, so {method} runs none of its code",
        }
    ]
    assert [row["step"] for row in output["observations"]] == ["mk", "after"]


def test_what_decides_is_the_class_not_its_metaclass_and_none_switches_an_operation_off(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            # Iteration falls back to __getitem__, so this one runs the target and is judged.
            _construct("ix", "harness_limits.Indexed", _returns(None)),
            _call("indexed", "ix", "__iter__", _returns([7, 8])),
            _call("has", "ix", "__contains__", _returns(True), args=[8]),
            # __iter__ = None stops the fallback, and EnumMeta's __iter__ and __len__ are not a member's.
            _construct("sl", "harness_limits.Sealed", _returns(None)),
            _call("sealed", "sl", "__iter__", _returns([7, 8])),
            _construct("rd", "harness_limits.red", _returns(None)),
            _call("member", "rd", "__iter__", _returns([])),
            _call("size", "rd", "__len__", _returns(1)),
        ],
    }
    output = run_in_process(doc)
    steps = observed_by_step(output)
    assert steps["indexed"]["matched"] is True and steps["has"]["matched"] is True
    assert [item["step"] for item in output["unattempted"]] == ["sealed", "member", "size"]


def test_an_undefined_operation_expected_to_raise_is_applied_and_judged(packages):
    plain = _returns({"repr": "<harness_limits.Plain object>", "type": "Plain"})
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct("mk", "harness_limits.Plain", plain),
            _call("right", "mk", "__iter__", _raises("TypeError")),
            _call("wrong", "mk", "__len__", _raises("ValueError")),
        ],
    }
    steps = observed_by_step(run_in_process(doc))
    assert steps["right"]["matched"] is True and steps["wrong"]["matched"] is False


def test_an_undefined_operation_in_a_loop_leaves_the_loop_unattempted(packages):
    plain = _returns({"repr": "<harness_limits.Plain object>", "type": "Plain"})
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct("mk", "harness_limits.Plain", plain),
            _loop("lp", 2, [_call("all", "mk", "__iter__", _returns([]))]),
        ],
    }
    assert run_in_process(doc)["unattempted"] == [
        {
            "step": "lp",
            "reason": "iteration 0, step all: its class Plain defines no __iter__ or __getitem__, "
            "so __iter__ runs none of its code",
        }
    ]


def test_in_on_an_endless_iterator_without_contains_leaves_the_step_unattempted(packages):
    endless = _returns({"repr": "<harness_limits.Endless object>", "type": "Endless"})
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct("mk", "harness_limits.Endless", endless),
            _call("has", "mk", "__contains__", _returns(False), args=["x"]),
        ],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "stopped" and output["unattempted"][0]["step"] == "has"


@pytest.mark.parametrize(
    ("target", "method", "args"),
    [
        ("harness_escape.clock", "__delattr__", ["system"]),
        ("harness_escape.clock", "__setattr__", ["sep", "x"]),
        ("harness_escape.ordered", "__repr__", []),
        ("harness_escape.ordered_class", "__delattr__", ["fromkeys"]),
        ("harness_escape.runner", "__setattr__", ["flag", 1]),
        ("harness_escape.builtin_module", "__delattr__", ["print"]),
    ],
)
def test_an_operation_on_a_foreign_object_the_target_returned_is_refused(
    packages, target, method, args
):
    output = run_in_process(_escape_doc(target, call=(method, args)))
    assert output["outcome"] == "error" and "outside the allowed packages" in output["reason"]
    assert os.sep == "/" and hasattr(os, "system") and hasattr(builtins, "print")


def test_an_operation_on_a_builtin_value_the_target_returned_runs(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct("mk", "harness_limits.pair", _returns([1, 2])),
            _call("n", "mk", "__len__", _returns(2)),
            _call("has", "mk", "__contains__", _returns(True), args=[2]),
        ],
    }
    assert run_in_process(doc)["outcome"] == "passed"


def _bag(sid, *items):
    summary = {"repr": f"Bag({list(items)!r})", "type": "Bag"}
    return _construct(sid, "harness_limits.Bag", _returns(summary), args=list(items))


PAIRER = _returns({"repr": "<harness_limits.Pairer object>", "type": "Pairer"})


def test_two_built_objects_are_passed_to_one_call_and_compared(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _bag("one", 1, 2),
            _bag("two", 3),
            _bag("same", 1, 2),
            _construct("p", "harness_limits.Pairer", PAIRER),
            _call("sizes", "p", "sizes", _returns([2, 1]), args=[{"$ref": "one"}, {"$ref": "two"}]),
            _call("equal", "one", "__eq__", _returns(True), args=[{"$ref": "same"}]),
            _call("differ", "one", "__eq__", _returns(False), args=[{"$ref": "two"}]),
            _construct("wrap", "harness_limits.Bag", _returns(None), args=[{"$ref": "two"}]),
            _call("held", "wrap", "__repr__", _returns("Bag([Bag([3])])")),
        ],
    }
    output = run_in_process(doc)
    steps = observed_by_step(output)
    # A construct step may take a built object too: the new bag holds the object two built.
    assert all(steps[sid]["matched"] for sid in ("sizes", "equal", "differ", "held"))


def test_a_repeated_step_passes_the_same_built_object_every_run(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _bag("bag", 1, 2),
            _construct("p", "harness_limits.Pairer", PAIRER),
            {**_call("grow", "p", "grow", _returns(None), args=[{"$ref": "bag"}]), "repeat": 3},
            _call("n", "bag", "__len__", _returns(5)),
        ],
    }
    assert run_in_process(doc)["outcome"] == "passed"


@pytest.mark.parametrize("ref", ["later", "ghost", "first", "c", 3, None, ["one"]])
def test_a_ref_to_anything_but_an_earlier_construct_refuses_the_trace(packages, ref):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _bag("one", 1),
            _construct("p", "harness_limits.Pairer", PAIRER),
            _call("first", "one", "__len__", _returns(1)),
            _call("c", "p", "sizes", _returns(None), args=[{"$ref": "one"}, {"$ref": ref}]),
            _bag("later", 2),
        ],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "error" and output["observations"] == []


@pytest.mark.parametrize(
    ("receiver", "method"), [("n", "__eq__"), ("items", "__contains__"), ("bag", "__setattr__")]
)
def test_an_operation_on_a_foreign_object_passed_by_ref_is_refused(packages, receiver, method):
    args = [{"$ref": "dt"}] if method != "__setattr__" else ["label", {"$ref": "dt"}]
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct("n", "harness_limits.pair", _returns([1, 2])),
            _construct("items", "harness_limits.pair", _returns([1, 2])),
            _bag("bag", 1),
            _construct("dt", "harness_limits.stamp", _returns(None)),
            _call("op", receiver, method, _returns(False), args=args),
        ],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "error" and "outside the allowed packages" in output["reason"]


def test_a_built_object_of_the_target_may_be_assigned_by_ref(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _bag("bag", 1),
            _bag("inner", 2),
            _call("set", "bag", "__setattr__", _returns(None), args=["label", {"$ref": "inner"}]),
            _call("read", "bag", "label", _returns({"repr": "Bag([2])", "type": "Bag"})),
        ],
    }
    output = run_in_process(doc)
    assert observed_by_step(output)["set"]["matched"] is True
    # The attribute now holds the built Bag itself, which JSON cannot carry, so reading it is not comparable.
    assert output["unattempted"] == [
        {"step": "read", "reason": "its returned value is not JSON, so it is not comparable"}
    ]


DEEP: list = [{"$ref": "one"}]
for _ in range(5000):
    DEEP = [DEEP]


@pytest.mark.parametrize(
    "arg", [[{"$ref": "one"}], {"key": {"$ref": "one"}}, [[{"$ref": "x"}]], DEEP]
)
def test_a_nested_ref_refuses_the_trace(packages, arg):
    doc = {
        "allow": ["harness_limits"],
        "steps": [_bag("one", 1), _call("c", "one", "__eq__", _returns(False), args=[arg])],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "error" and "nests a $ref" in output["reason"]


def test_a_ref_to_an_object_that_was_never_built_leaves_the_step_unattempted(packages):
    doc = {
        "allow": ["harness_limits", "harness_queue_ok"],
        "steps": [
            _construct(
                "bad", "harness_queue_ok.WaitingQueue", _raises("TypeError"), args=[1, 2, 3]
            ),
            _construct("p", "harness_limits.Pairer", PAIRER),
            _call("c", "p", "sizes", _returns([0, 0]), args=[{"$ref": "bad"}, {"$ref": "bad"}]),
        ],
    }
    output = run_in_process(doc)
    assert output["unattempted"] == [{"step": "c", "reason": "argument bad was not constructed"}]


def _set_capacity(package: str) -> dict:
    """q.capacity = 2 on a queue whose capacity is documented read-only: assigning it must raise AttributeError."""
    doc = worked_example(package)
    doc["steps"] = [
        doc["steps"][0],
        {
            **_call("set", "mk", "__setattr__", _raises("AttributeError"), args=["capacity", 2]),
            "expect": {
                "observation": "set.o",
                "obligations": ["queue.capacity-read-only@1"],
                "outcome": _raises("AttributeError"),
            },
        },
    ]
    return doc


def test_a_read_only_capacity_whose_setter_accepts_a_value_is_caught(packages):
    assert run_in_process(_set_capacity("harness_queue_ok"))["outcome"] == "passed"
    caught = observed_by_step(run_in_process(_set_capacity("harness_queue_settable")))["set"]
    assert caught["matched"] is False and caught["observed"]["returned"] is None

    # A known-bad control that expects the assignment to return is rejected by the comparator.
    body = TraceBody.model_validate(
        {
            "entry_point": "harness_queue_ok.WaitingQueue",
            "steps": _set_capacity("harness_queue_ok")["steps"],
        }
    )
    controls = Controls.model_validate(
        {
            "known_good": [_sequence(body, {})],
            "known_bad": [_sequence(body, {"set": _returns(None)})],
        }
    )
    assert execute.controls_ok(body, controls, ["queue.capacity-read-only@1"]) == (True, [])


def _filled(package, capacity, repeat):
    """Fill a queue with one repeated setup step, then enqueue once more, expecting QueueFull."""
    doc = worked_example(package)
    doc["steps"] = [
        {**doc["steps"][0], "args": [capacity]},
        {**_call("fill", "mk", "enqueue", _returns(None), args=["A"]), "repeat": repeat},
        _call("size", "mk", "__len__", _returns(repeat)),
        _call("over", "mk", "enqueue", _raises(f"{package}.QueueFull"), args=["B"]),
    ]
    return doc


def test_a_repeated_step_fills_a_queue_past_256_and_reaches_a_defect_that_shows_only_there(
    packages,
):
    healthy = run_in_process(_filled("harness_queue_ok", 300, 300))
    assert healthy["outcome"] == "passed"
    assert [item["step"] for item in healthy["observations"]] == ["mk", "fill", "size", "over"]

    assert run_in_process(_filled("harness_queue_large", 3, 3))["outcome"] == "passed"
    defective = run_in_process(_filled("harness_queue_large", 300, 300))
    assert defective["outcome"] == "failed"
    assert [i["step"] for i in defective["observations"] if not i["matched"]] == ["over"]


def test_a_repeated_step_records_its_first_mismatch_and_stops_there(packages):
    output = run_in_process(_filled("harness_queue_ok", 3, 5))
    steps = observed_by_step(output)
    assert steps["fill"]["matched"] is False
    assert steps["fill"]["observed"]["raised"] == "harness_queue_ok.QueueFull"

    # The second dequeue is the first to mismatch; the third never runs, so C is still queued.
    doc = worked_example("harness_queue_ok")
    doc["steps"] = [
        *doc["steps"][:1],
        *(_call(x, "mk", "enqueue", _returns(None), args=[x]) for x in "ABC"),
        {**_call("drain", "mk", "dequeue", _returns("A")), "repeat": 3},
        _call("left", "mk", "__len__", _returns(1)),
    ]
    steps = observed_by_step(run_in_process(doc))
    assert steps["drain"]["observed"]["returned"] == "B" and steps["drain"]["matched"] is False
    assert steps["left"]["matched"] is True


def test_each_run_of_a_repeated_step_gets_its_own_copy_of_the_arguments(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct("mk", "harness_limits.Sleeper", _returns(None)),
            {**_call("mark", "mk", "mark", _returns(1), args=[{}]), "repeat": 3},
        ],
    }
    assert observed_by_step(run_in_process(doc))["mark"]["matched"] is True


@pytest.mark.parametrize("repeat", [0, -1, True, 1.5, "3", None])
def test_a_repeat_that_is_not_a_positive_integer_refuses_the_trace(packages, repeat):
    assert run_in_process(_filled("harness_queue_ok", 3, repeat))["outcome"] == "error"


def test_the_calls_of_a_trace_are_capped_with_every_repeat_counted(packages, monkeypatch):
    monkeypatch.setattr(trace_harness, "MAX_CALLS", 7)  # five fills, then size and over
    assert run_in_process(_filled("harness_queue_ok", 5, 5))["outcome"] == "passed"
    over = run_in_process(_filled("harness_queue_ok", 6, 6))
    assert over["outcome"] == "error" and over["reason"] == "a trace runs at most 7 calls"


def test_a_step_that_tests_an_obligation_or_constructs_may_not_repeat(packages):
    doc = _filled("harness_queue_ok", 3, 3)
    doc["steps"][1]["expect"]["obligations"] = ["o1@1"]
    tested = run_in_process(doc)
    assert tested["outcome"] == "error" and "may not repeat" in tested["reason"]

    doc = _filled("harness_queue_ok", 3, 3)
    doc["steps"][0]["repeat"] = 2
    assert run_in_process(doc)["outcome"] == "error"


def test_a_call_on_an_object_no_step_built_is_refused(packages):
    doc = worked_example("harness_queue_ok")
    doc["steps"] = [_call("a", "ghost", "dequeue", _returns(None))]
    assert run_in_process(doc)["outcome"] == "error"


def test_a_missing_or_extra_field_refuses_the_trace(packages):
    doc = worked_example("harness_queue_ok")
    doc["steps"][1]["extra"] = 1
    assert run_in_process(doc)["outcome"] == "error"
    assert run_in_process({"allow": ["harness_queue_ok"]})["outcome"] == "error"
    refused = json.loads(trace_harness.harness_output("not json"))
    assert refused["outcome"] == "error" and refused["observations"] == []


def test_nan_in_the_input_refuses_the_trace(packages):
    doc = worked_example("harness_queue_ok")
    text = json.dumps(doc).replace("[3]", "[NaN]")
    assert json.loads(trace_harness.harness_output(text))["outcome"] == "error"


def test_more_than_500_steps_is_refused(packages):
    step = _call("a", "mk", "capacity", _returns(3))
    doc = {
        "allow": ["harness_limits"],
        "steps": [_construct("mk", "harness_limits.Sleeper", _returns(None))],
    }
    doc["steps"] += [
        dict(step, id=f"s{index}", expect={"observation": f"s{index}.o", "outcome": _returns(3)})
        for index in range(trace_harness.MAX_STEPS)
    ]
    assert run_in_process(doc)["outcome"] == "error"


def test_a_slow_step_times_out_and_the_run_continues(packages, monkeypatch):
    monkeypatch.setattr(trace_harness, "STEP_SECONDS", 0.2)
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct(
                "mk",
                "harness_limits.Sleeper",
                _returns({"repr": "<harness_limits.Sleeper object>", "type": "Sleeper"}),
            ),
            _call("nap", "mk", "nap", _returns("awake"), args=[5]),
            _call("after", "mk", "value", _returns(7)),
        ],
    }
    output = run_in_process(doc)
    steps = observed_by_step(output)
    assert steps["nap"]["observed"] == {
        "raised": "StepTimeout",
        "message": "step exceeded 0.2 seconds",
    }
    assert steps["nap"]["matched"] is False
    assert steps["after"]["matched"] is True
    assert output["outcome"] == "failed"


def test_an_output_over_the_size_limit_is_replaced_by_an_error(packages, monkeypatch):
    monkeypatch.setattr(trace_harness, "MAX_OUTPUT", 300)
    output = run_in_process(worked_example("harness_queue_ok"))
    assert output["outcome"] == "error" and output["reason"] == "output exceeded the size limit"


def test_a_large_or_non_json_value_is_summarised_not_dropped(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct(
                "mk",
                "harness_limits.Sleeper",
                _returns({"repr": "<harness_limits.Sleeper object>", "type": "Sleeper"}),
            ),
            _call("big", "mk", "big", _returns(None)),
            _call("odd", "mk", "odd", _returns(None)),
            _call("nan", "mk", "not_a_number", _returns(None)),
            _call("pair", "mk", "pair", _returns([1, "two"])),
            _call("me", "mk", "me", _returns(None)),
        ],
    }
    result = run_in_process(doc)
    steps = observed_by_step(result)
    big = steps["big"]["observed"]["returned"]
    assert big["type"] == "list" and len(big["repr"]) <= trace_harness.MAX_VALUE
    # A value JSON cannot carry is not comparable with a value expectation: the step is unattempted, never judged.
    reasons = {item["step"]: item["reason"] for item in result["unattempted"]}
    assert "not comparable" in reasons["odd"] and "not comparable" in reasons["nan"]
    assert "odd" not in steps and "nan" not in steps
    assert steps["pair"]["observed"]["returned"] == [1, "two"] and steps["pair"]["matched"]
    assert "not comparable" in reasons["me"] and "me" not in steps


@pytest.mark.parametrize("expected", [_returns(1), _raises("ValueError")])
def test_an_integer_too_long_to_encode_is_never_the_targets_error(packages, expected):
    # json.dumps raises ValueError past Python's digit limit; the target itself returned normally.
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct("mk", "harness_limits.Sleeper", _returns(None)),
            _call("huge", "mk", "huge", expected),
        ],
    }
    output = run_in_process(doc)
    seen = observed_by_step(output).get("huge")
    if expected["kind"] == "returns":
        assert seen is None and "not comparable" in output["unattempted"][0]["reason"]
    else:
        assert seen["matched"] is False and "returned" in seen["observed"]


def test_target_output_cannot_corrupt_the_document(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct(
                "mk",
                "harness_limits.Sleeper",
                _returns({"repr": "<harness_limits.Sleeper object>", "type": "Sleeper"}),
            ),
            _call("chat", "mk", "chatter", _returns("quiet")),
        ],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "passed"


@pytest.mark.parametrize("expected", ["TypeError", "ValueError"])
def test_a_construct_of_a_non_callable_is_unattempted(packages, expected):
    # The harness's own error is not the target's, so it neither matches nor mismatches.
    doc = {
        "allow": ["harness_limits"],
        "steps": [_construct("mk", "harness_limits.CONSTANT", _raises(expected))],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "stopped" and output["observations"] == []
    assert output["unattempted"] == [
        {"step": "mk", "reason": "harness_limits.CONSTANT is not a class or function"}
    ]


@pytest.mark.parametrize("expected", ["AttributeError", "TypeError"])
def test_a_call_that_gives_arguments_to_an_attribute_is_unattempted(packages, expected):
    # A check that writes `queue.capacity = 5` as a call is the check's mistake, never the target's behaviour.
    doc = worked_example("harness_queue_ok")
    doc["steps"] = [
        doc["steps"][0],
        _call("before", "mk", "capacity", _returns(3)),
        _call("assign", "mk", "capacity", _raises(expected), args=[5]),
        _call("after", "mk", "capacity", _returns(3)),
    ]
    output = run_in_process(doc)
    assert output["outcome"] == "stopped"
    assert output["unattempted"] == [
        {
            "step": "assign",
            "reason": "capacity is an attribute, not a method, and takes no arguments",
        }
    ]
    steps = observed_by_step(output)
    assert set(steps) == {"mk", "before", "after"}
    assert all(item["matched"] for item in steps.values())


def test_a_type_error_from_the_target_is_still_an_observation(packages):
    doc = worked_example("harness_queue_ok")
    doc["steps"] = [doc["steps"][0], _call("a", "mk", "enqueue", _raises("TypeError"))]
    output = run_in_process(doc)
    assert output["outcome"] == "passed" and output["unattempted"] == []


def test_matching_is_strict_about_json_types():
    assert trace_harness.matches({"kind": "returns", "value": 1}, {"returned": 1})
    assert not trace_harness.matches({"kind": "returns", "value": 1}, {"returned": True})
    assert not trace_harness.matches({"kind": "returns", "value": 1}, {"returned": 1.0})
    assert not trace_harness.matches(
        {"kind": "raises", "exception": "QueueFull"}, {"returned": None}
    )
    assert trace_harness.matches(
        {"kind": "raises", "exception": "QueueFull"}, {"raised": "QueueFull", "message": ""}
    )


def test_the_harness_is_one_stdlib_only_file_that_parses_as_python_310():
    source = HARNESS.read_text(encoding="utf-8")
    tree = ast.parse(source, feature_version=(3, 10))
    imported = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            imported.update(alias.name.split(".")[0] for alias in node.names)
        elif isinstance(node, ast.ImportFrom) and not node.level:
            imported.add(node.module.split(".")[0])
    assert imported <= set(sys.stdlib_module_names)
    assert "hypertrial" not in imported


def _subprocess_env(root: Path) -> dict:
    env = dict(os.environ)
    env["PYTHONPATH"] = str(root)
    return env


def test_the_harness_runs_as_a_script_on_stdin_and_as_c_with_the_trace_as_argument(packages):
    payload = json.dumps(worked_example("harness_queue_ok"))
    as_script = subprocess.run(
        [sys.executable, str(HARNESS)],
        input=payload,
        capture_output=True,
        text=True,
        env=_subprocess_env(packages),
        check=True,
    )
    as_argument = subprocess.run(
        [sys.executable, "-P", "-c", HARNESS.read_text(encoding="utf-8"), payload],
        capture_output=True,
        text=True,
        env=_subprocess_env(packages),
        check=True,
    )
    assert as_script.stdout == as_argument.stdout
    assert not as_script.stdout.endswith("\n")
    assert json.loads(as_script.stdout)["outcome"] == "passed"


ENQUEUE = "queue.enqueue@1"


def _worked_body() -> TraceBody:
    return TraceBody.model_validate(
        {"entry_point": "harness_queue_ok.WaitingQueue", "steps": _record_steps()}
    )


def test_controls_accept_the_good_sequences_and_reject_the_bad_ones(packages):
    body = _worked_body()
    controls = Controls.model_validate(
        {
            "known_good": [
                _sequence(body, {"d": _raises("harness_queue_ok.QueueFull"), "deq1": _returns("A")})
            ],
            "known_bad": [_sequence(body, {"d": _returns(None), "deq1": _returns("A")})],
        }
    )
    assert execute.controls_ok(body, controls, [ENQUEUE]) == (True, [])


def test_a_complete_known_bad_sequence_that_changes_one_outcome_passes(packages):
    body = _worked_body()
    controls = Controls.model_validate(
        {
            "known_good": [_sequence(body, {"d": _raises("harness_queue_ok.QueueFull")})],
            "known_bad": [_sequence(body, {"d": _returns(None)})],
        }
    )
    assert execute.controls_ok(body, controls, [ENQUEUE]) == (True, [])


def test_an_empty_known_bad_sequence_is_refused_as_structurally_invalid(packages):
    body = _worked_body()
    controls = Controls.model_validate({"known_good": [_sequence(body, {})], "known_bad": [[]]})
    ok, reasons = execute.controls_ok(body, controls, [ENQUEUE])
    assert not ok
    assert (
        f"known-bad control sequence 0 is incomplete: it has 0 observations for {len(body.steps)} steps"
        in reasons
    )


def test_a_truncated_known_bad_sequence_is_refused_as_structurally_invalid(packages):
    body = _worked_body()
    controls = Controls.model_validate(
        {
            "known_good": [_sequence(body, {})],
            "known_bad": [_sequence(body, {"d": _returns(None)})[:-1]],
        }
    )
    ok, reasons = execute.controls_ok(body, controls, [ENQUEUE])
    assert not ok
    assert any(
        reason.startswith("known-bad control sequence 0 is incomplete: it has")
        for reason in reasons
    )


def test_a_known_bad_sequence_with_an_unknown_observation_id_is_refused(packages):
    body = _worked_body()
    bad = _sequence(body, {"d": _returns(None)})
    bad[4] = bad[4].model_copy(update={"observation": "no-such-observation"})
    controls = Controls.model_validate({"known_good": [_sequence(body, {})], "known_bad": [bad]})
    ok, reasons = execute.controls_ok(body, controls, [ENQUEUE])
    assert not ok
    assert (
        "known-bad control sequence 0 is incomplete: step d names observation no-such-observation, not d.o"
        in reasons
    )


def test_a_negative_control_for_one_obligation_does_not_cover_another(packages):
    body = TraceBody.model_validate(
        {
            "entry_point": "harness_queue_ok.WaitingQueue",
            "steps": [
                _record_construct(),
                _record_call("d", ["queue.enqueue@1"]),
                _record_call("deq1", ["queue.dequeue@1"]),
            ],
        }
    )
    controls = Controls.model_validate(
        {
            "known_good": [_sequence(body, {"d": _raises("harness_queue_ok.QueueFull")})],
            # changes only the enqueue observation
            "known_bad": [_sequence(body, {"d": _returns(None)})],
        }
    )
    ok, reasons = execute.controls_ok(body, controls, ["queue.enqueue@1", "queue.dequeue@1"])
    assert not ok
    assert reasons == [
        "no known-bad sequence first differs at an observation of obligation queue.dequeue@1"
    ]


def test_a_known_bad_sequence_whose_first_difference_is_setup_covers_no_obligation(packages):
    body = TraceBody.model_validate(
        {
            "entry_point": "harness_queue_ok.WaitingQueue",
            "steps": [
                _record_construct(),
                _record_call("a", []),
                _record_call("d", ["queue.enqueue@1"]),
            ],
        }
    )
    controls = Controls.model_validate(
        {
            "known_good": [_sequence(body, {"d": _raises("harness_queue_ok.QueueFull")})],
            # changes only the setup step: it is rejected, but it covers no obligation
            "known_bad": [_sequence(body, {"a": _raises("harness_queue_ok.QueueFull")})],
        }
    )
    ok, reasons = execute.controls_ok(body, controls, ["queue.enqueue@1"])
    assert not ok
    assert reasons == [
        "no known-bad sequence first differs at an observation of obligation queue.enqueue@1"
    ]


def test_a_known_bad_sequence_changing_setup_and_a_tagged_step_does_not_cover_the_tagged_one(
    packages,
):
    body = TraceBody.model_validate(
        {
            "entry_point": "harness_queue_ok.WaitingQueue",
            "steps": [
                _record_construct(),
                _record_call("a", []),
                _record_call("d", ["queue.enqueue@1"]),
            ],
        }
    )
    controls = Controls.model_validate(
        {
            "known_good": [_sequence(body, {"d": _raises("harness_queue_ok.QueueFull")})],
            # changes the setup step a and the tagged step d: the first difference is a
            "known_bad": [
                _sequence(
                    body,
                    {"a": _raises("harness_queue_ok.QueueFull"), "d": _returns(None)},
                )
            ],
        }
    )
    ok, reasons = execute.controls_ok(body, controls, ["queue.enqueue@1"])
    assert not ok
    assert reasons == [
        "no known-bad sequence first differs at an observation of obligation queue.enqueue@1"
    ]


def test_a_comparator_that_cannot_tell_good_from_bad_is_reported(packages, monkeypatch):
    body = _worked_body()
    controls = Controls.model_validate(
        {
            "known_good": [_sequence(body, {"d": _raises("harness_queue_ok.QueueFull")})],
            "known_bad": [_sequence(body, {"d": _returns(None)})],
        }
    )
    monkeypatch.setattr(trace_harness, "matches", lambda expected, observed: True)
    ok, reasons = execute.controls_ok(body, controls, [ENQUEUE])
    assert not ok
    assert "known-bad sequence 0 is accepted" in reasons


def test_controls_must_declare_both_kinds_of_sequence(packages):
    ok, reasons = execute.controls_ok(_worked_body(), Controls(), [ENQUEUE])
    assert not ok
    assert "no known-good sequence is declared" in reasons
    assert "no known-bad sequence is declared" in reasons


def _record_construct() -> dict:
    return next(step for step in _record_steps() if step["op"] == "construct")


def _record_call(sid: str, obligations: list[str]) -> dict:
    """The worked example's call step sid, re-tagged with the given obligations."""
    step = next(step for step in _record_steps() if step["id"] == sid)
    return {**step, "expect": {**step["expect"], "obligations": obligations}}


def _record_steps() -> list[dict]:
    """The worked example as TraceBody steps: the record model wants obligations and observation IDs. Constructs test
    nothing, so they carry none; every call tests the enqueue obligation."""
    steps = []
    for step in worked_example("harness_queue_ok")["steps"]:
        obligations = [] if step["op"] == "construct" else [ENQUEUE]
        expect = {
            "observation": step["expect"]["observation"],
            "obligations": obligations,
            "outcome": step["expect"]["outcome"],
        }
        steps.append({**{k: v for k, v in step.items() if k != "expect"}, "expect": expect})
    return steps


def _sequence(body: TraceBody, overrides: dict) -> list[Observation]:
    """A complete observation sequence for the worked example: each step meets its expectation unless overridden."""
    sequence = []
    for step in body.steps:
        outcome = overrides.get(step.id, step.expect.outcome.model_dump())
        if isinstance(outcome, dict):
            outcome = _outcome(outcome)
        sequence.append(
            Observation.model_validate(
                {"step": step.id, "observation": step.expect.observation, "outcome": outcome}
            )
        )
    return sequence


def _outcome(spec: dict) -> dict:
    if spec["kind"] == "returns":
        return {"kind": "returns", "value": spec["value"]}
    return {"kind": "raises", "exception": spec["exception"]}


def _escape_doc(target, args=(), call=None):
    """A trace that constructs an object of harness_escape, then calls one of its names with args."""
    steps = [_construct("mk", target, _returns(None), args=args)]
    if call is not None:
        steps.append(_call("c", "mk", call[0], _returns(None), args=call[1]))
    return {"allow": ["harness_escape"], "steps": steps}


@pytest.mark.parametrize(
    "target",
    [
        "harness_escape.sub.os.popen",
        "harness_escape.importlib.import_module",
        "harness_escape.OrderedDict",
    ],
)
def test_a_target_reached_through_an_import_of_another_package_is_refused(packages, target):
    output = run_in_process(_escape_doc(target, args=["echo ran"]))
    assert output["outcome"] == "error"
    assert output["observations"] == []
    assert output["reason"] == f"{target} is outside the allowed packages"


@pytest.mark.parametrize(
    "method, args",
    [("shell", ["echo ran"]), ("mod", [])],
)
def test_a_call_to_a_stdlib_callable_or_module_held_by_a_target_object_is_refused(
    packages, method, args
):
    doc = _escape_doc("harness_escape.Holder", call=(method, args))
    output = run_in_process(doc)
    assert output["outcome"] == "error" and output["observations"] == []


def test_a_call_through_an_allowed_object_still_runs(packages):
    doc = _escape_doc("harness_escape.make", call=("ping", []))
    observed = observed_by_step(run_in_process(doc))
    assert observed["c"]["observed"]["returned"] == "pong"


def test_a_value_larger_than_the_summary_limit_matches_its_expected_value(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct(
                "mk",
                "harness_limits.Sleeper",
                _returns({"repr": "<harness_limits.Sleeper object>", "type": "Sleeper"}),
            ),
            _call("big", "mk", "big", _returns(list(range(5000)))),
        ],
    }
    assert observed_by_step(run_in_process(doc))["big"]["matched"] is True


def test_a_value_that_differs_only_beyond_the_summary_limit_does_not_match(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct(
                "mk",
                "harness_limits.Sleeper",
                _returns({"repr": "<harness_limits.Sleeper object>", "type": "Sleeper"}),
            ),
            _call("big", "mk", "big", _returns(list(range(4999)) + [0])),
        ],
    }
    assert observed_by_step(run_in_process(doc))["big"]["matched"] is False


def test_an_exception_class_is_matched_by_its_qualified_name(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct(
                "mk",
                "harness_limits.Raiser",
                _returns({"repr": "<harness_limits.Raiser object>", "type": "Raiser"}),
            ),
            _call("shadow", "mk", "shadow", _raises("harness_limits.ValueError")),
            _call("bare", "mk", "shadow", _raises("ValueError")),
        ],
    }
    steps = observed_by_step(run_in_process(doc))
    assert steps["shadow"]["observed"]["raised"] == "harness_limits.ValueError"
    assert steps["shadow"]["matched"] is True
    assert steps["bare"]["matched"] is False


def test_a_target_that_swallows_the_step_timeout_cannot_hold_the_harness(packages, monkeypatch):
    monkeypatch.setattr(trace_harness, "STEP_SECONDS", 0.2)
    source = HARNESS.read_text(encoding="utf-8")
    payload = json.dumps(
        {
            "allow": ["harness_limits"],
            "steps": [
                _construct(
                    "mk",
                    "harness_limits.Stubborn",
                    _returns({"repr": "<harness_limits.Stubborn object>", "type": "Stubborn"}),
                ),
                _call("spin", "mk", "spin", _returns(None)),
            ],
        }
    )
    finished = subprocess.run(
        [sys.executable, "-P", "-c", source, payload],
        capture_output=True,
        text=True,
        env=_subprocess_env(packages) | {"HYPERTRIAL_STEP_SECONDS": "0.2"},
        timeout=60,
    )
    assert finished.returncode != 0 or '"outcome":"error"' in finished.stdout


def test_a_standard_library_module_named_like_an_allowed_package_is_refused(packages):
    doc = {
        "allow": ["json"],
        "steps": [
            _construct("mk", "json.JSONDecoder", _returns({"repr": "x", "type": "JSONDecoder"}))
        ],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "error" and output["observations"] == []
    assert "not the package in the target's source tree" in output["reason"]


def test_a_package_outside_the_target_roots_is_a_refusal_not_a_mismatch(packages):
    """The venv case: a package importable from outside the target. Its refusal ends the run as an error, so it can
    never be an observed PermissionError that a contradiction could be built on."""
    doc = {
        "allow": ["harness_shadow"],
        "steps": [
            _construct(
                "mk",
                "harness_shadow.Thing",
                _returns({"repr": "<harness_shadow.Thing object>", "type": "Thing"}),
            ),
            _call("c", "mk", "value", _returns("shadow")),
        ],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "error" and output["observations"] == []
    assert output["reason"] == "harness_shadow is not the package in the target's source tree"


def test_a_namespace_package_in_the_target_tree_resolves_and_traces(packages):
    doc = {
        "allow": ["harness_namespace"],
        "steps": [
            _construct(
                "mk",
                "harness_namespace.mod.Thing",
                _returns({"repr": "<harness_namespace.mod.Thing object>", "type": "Thing"}),
            ),
            _call("c", "mk", "value", _returns("ns")),
        ],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "passed"
    assert all(item["matched"] for item in output["observations"])


def test_an_exception_the_target_itself_raises_is_an_observation(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _construct(
                "mk",
                "harness_limits.Sleeper",
                _returns({"repr": "<harness_limits.Sleeper object>", "type": "Sleeper"}),
            ),
            _call("d", "mk", "denied", _raises("PermissionError")),
        ],
    }
    output = run_in_process(doc)
    assert output["outcome"] == "passed"
    assert observed_by_step(output)["d"]["observed"]["raised"] == "PermissionError"


def _loop(sid, times, steps, outcome=None, **fields):
    expect = {"observation": f"{sid}.o", "outcome": outcome or _returns(None), **fields}
    return {"op": "loop", "id": sid, "times": times, "steps": steps, "expect": expect}


def _drained(times):
    """A capacity-1 queue through `times` rounds of enqueue i then dequeue, then the next call, which tests an obligation."""
    doc = worked_example("harness_queue_ok")
    doc["steps"] = [
        {**doc["steps"][0], "args": [1]},
        _loop(
            "rounds",
            times,
            [
                _call("enq", "mk", "enqueue", _returns(None), args=[{"$i": 0}]),
                _call("deq", "mk", "dequeue", _returns({"$i": 0})),
            ],
        ),
        {
            **_call("next", "mk", "enqueue", _returns(None), args=["x"]),
            "expect": {"observation": "next.o", "obligations": ["q@1"], "outcome": _returns(None)},
        },
        _call("full", "mk", "enqueue", _raises("harness_queue_ok.QueueFull"), args=["y"]),
    ]
    return doc


def test_a_loop_drains_a_capacity_one_queue_257_times_and_then_tests_the_next_call(packages):
    output = run_in_process(_drained(257))
    assert output["outcome"] == "passed"
    rounds = observed_by_step(output)["rounds"]
    assert rounds == {
        "step": "rounds",
        "observation": "rounds.o",
        "observed": {"returned": 256, "sha256": trace_harness.digest(256)},
        "matched": True,
        "iteration": 256,
        "inner": "deq",
    }


def test_a_loop_stops_at_its_first_mismatch_and_names_the_iteration_and_step(packages):
    doc = worked_example("harness_queue_ok")
    doc["steps"] = [
        doc["steps"][0],
        _loop("fill", 5, [_call("enq", "mk", "enqueue", _returns(None), args=[{"$i": 10}])]),
        _call("size", "mk", "__len__", _returns(3)),
        _call("first", "mk", "dequeue", _returns(10)),
    ]
    output = run_in_process(doc)
    steps = observed_by_step(output)
    assert steps["fill"]["matched"] is False
    assert (steps["fill"]["iteration"], steps["fill"]["inner"]) == (3, "enq")
    assert steps["fill"]["observed"]["raised"] == "harness_queue_ok.QueueFull"
    # The loop stopped at iteration 3, so the fourth enqueue never ran a second time and the queue holds 10, 11, 12.
    assert steps["size"]["matched"] and steps["first"]["matched"]


def test_a_ref_in_a_loop_passes_the_same_object_every_iteration(packages):
    doc = {
        "allow": ["harness_limits"],
        "steps": [
            _bag("bag", 1, 2),
            _construct("p", "harness_limits.Pairer", PAIRER),
            _loop("grow", 3, [_call("g", "p", "grow", _returns(None), args=[{"$ref": "bag"}])]),
            _call("n", "bag", "__len__", _returns(5)),
        ],
    }
    assert run_in_process(doc)["outcome"] == "passed"


def test_a_loop_whose_call_cannot_be_judged_or_whose_object_was_never_built_is_unattempted(
    packages,
):
    doc = {
        "allow": ["harness_limits", "harness_queue_ok"],
        "steps": [
            _construct("s", "harness_limits.Sleeper", _returns(None)),
            _construct(
                "bad", "harness_queue_ok.WaitingQueue", _raises("TypeError"), args=[1, 2, 3]
            ),
            _loop(
                "l", 2, [_call("v", "s", "value", _returns(7)), _call("me", "s", "me", _returns(1))]
            ),
            _loop(
                "m",
                2,
                [_call("v2", "s", "value", _returns(7)), _call("q", "bad", "__len__", _returns(0))],
            ),
        ],
    }
    assert run_in_process(doc)["unattempted"] == [
        {
            "step": "l",
            "reason": "iteration 0, step me: its returned value is not JSON, so it is not comparable",
        },
        {"step": "m", "reason": "receiver bad was not constructed"},
    ]


def test_the_calls_of_a_loop_count_toward_the_limit(packages, monkeypatch):
    monkeypatch.setattr(trace_harness, "MAX_CALLS", 2 * 257 + 2)
    assert run_in_process(_drained(257))["outcome"] == "passed"
    over = run_in_process(_drained(258))
    assert (
        over["outcome"] == "error" and over["reason"] == f"a trace runs at most {2 * 257 + 2} calls"
    )


def _with(change):
    doc = _drained(3)
    change(doc["steps"][1])
    return doc


@pytest.mark.parametrize(
    "change",
    [
        lambda loop: loop["steps"][0]["expect"].update(obligations=["q@1"]),
        lambda loop: loop["expect"].update(obligations=["q@1"]),
        lambda loop: loop["expect"].update(outcome=_returns(0)),
        lambda loop: loop["steps"].append(
            _loop("inner", 2, [_call("z", "mk", "__len__", _returns(0))])
        ),
        lambda loop: loop["steps"][0].update(repeat=2),
        lambda loop: loop.update(times=0),
        lambda loop: loop.update(times=True),
        lambda loop: loop.update(steps=[]),
        lambda loop: loop["steps"][0].update(args=[{"$i": "0"}]),
        lambda loop: loop["steps"][0].update(args=[[{"$i": 0}]]),
        lambda loop: loop["steps"][1]["expect"].update(outcome=_returns([{"$i": 0}])),
        lambda loop: loop["steps"][0].update(id="mk"),
        lambda loop: loop["steps"][0].update(receiver="rounds"),
    ],
)
def test_a_malformed_loop_refuses_the_trace(packages, change):
    output = run_in_process(_with(change))
    assert output["outcome"] == "error" and output["observations"] == []


def test_a_counter_outside_a_loop_refuses_the_trace(packages):
    doc = worked_example("harness_queue_ok")
    doc["steps"][1]["args"] = [{"$i": 0}]
    assert run_in_process(doc)["outcome"] == "error"
    doc = worked_example("harness_queue_ok")
    doc["steps"][5]["expect"]["outcome"] = _returns({"$i": 0})
    assert run_in_process(doc)["outcome"] == "error"
