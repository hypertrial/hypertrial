import collections
import decimal
import sqlite3


class Ledger:
    def __init__(self, start=0):
        if start < 0:
            raise ValueError("start is negative")
        self.size = start

    def feed(self, amount):
        self.size += amount
        return self.size


class Holder:
    def __init__(self):
        self.v = 1


class Sized:
    __len__ = len

    def __init__(self):
        self.items = [1]


class Slotted:
    __slots__ = ("a",)

    def __init__(self, set_a=False):
        if set_a:
            self.a = 1


class Dynamic:
    def __init__(self):
        self._d = {"size": 3}
        self.tag = "t"
        self.tag = "t"

    def __getattr__(self, name):
        try:
            return self.__dict__["_d"][name]
        except KeyError:
            raise AttributeError(name) from None


class Child(Dynamic):
    pass


class Proxy:
    def __init__(self):
        self._d = {"cap": 1}

    def __getattr__(self, name):
        try:
            return self.__dict__["_d"][name]
        except KeyError:
            raise AttributeError(name) from None

    def __setattr__(self, name, value):
        if name == "_d":
            object.__setattr__(self, name, value)
        else:
            self.__dict__["_d"][name] = value


class Guarded:
    def __init__(self):
        self.x = 1

    def __getattribute__(self, name):
        if name == "secret":
            raise AttributeError(name)
        return object.__getattribute__(self, name)


class Getter:
    def __init__(self):
        self._x = 4

    @property
    def doubled(self):
        return self._x * 2


class Brittle:
    def __init__(self):
        self.k = 1

    @property
    def broken(self):
        raise ValueError("broken property")


class Recursive:
    def __init__(self):
        self.k = 1

    @property
    def deep(self):
        return self.deep


class Caller:
    def __call__(self):
        raise RuntimeError("the harness must not call a kept object")


class Spinner:
    def __init__(self):
        self.k = 1

    @property
    def spin(self):
        while True:
            pass


class Conn:
    def __new__(cls):
        return sqlite3.connect(":memory:")


class MyList(list):
    pass


class Queue(collections.deque):
    pass


class Counts(collections.defaultdict):
    pass


class Meta(type):
    def __getattr__(cls, name):
        raise AttributeError(name)


class WithMeta(metaclass=Meta):
    def __init__(self):
        self.v = 1


def _factory():
    class Inner:
        def __init__(self):
            self.v = 0

    return Inner


Made = _factory()


def helper_a():
    return "a"


def helper_b():
    return "b"


def branchy(n):
    if n == 0:
        return helper_a()
    return helper_b()


def hand():
    return len


def give_module():
    import json

    return json


def give_class():
    return Ledger


def give_fn():
    return helper_a


def make_callable():
    return Caller()


def make_queue():
    return Queue()


def make_counts():
    return Counts(int)


def make_decimal():
    return decimal.Decimal("1")


def accept(*args):
    return None


def boom():
    raise ValueError("boom")


def mutate_list(xs):
    xs.append(1)
    return len(xs)


def subclassed():
    return MyList([1])


def dollar():
    return {"$a": 1}


def bad_key():
    return {"\udcff": 1}


def nested(depth):
    value = 0
    for _ in range(depth):
        value = [value]
    return value


def surrogate():
    return "\udcff"


def blob():
    return "x" * 8000
