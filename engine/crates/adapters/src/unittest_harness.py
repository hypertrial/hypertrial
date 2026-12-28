"""Run explicitly named unittest cases inside the isolated runner."""

import contextlib
import inspect
import io
import json
import os
import sys
import unittest
import warnings


class BoundedOutput(io.TextIOBase):
    def __init__(self):
        self.size = 0
        self.exceeded = False

    def write(self, text):
        self.size += len(text.encode("utf-8", errors="replace"))
        self.exceeded |= self.size > 65536
        return len(text)


def flatten(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from flatten(item)
        else:
            yield item


def validate_case(case):
    name = getattr(case, "_testMethodName", "")
    if not name.startswith("test"):
        raise ValueError("not a test method")
    method = inspect.unwrap(getattr(case, name))
    if inspect.isgeneratorfunction(method) or inspect.isasyncgenfunction(method):
        raise ValueError("generator tests are unsupported")
    if inspect.iscoroutinefunction(method) and not isinstance(
        case, unittest.IsolatedAsyncioTestCase
    ):
        raise ValueError("async test requires IsolatedAsyncioTestCase")
    for item in (type(case), method):
        path = inspect.getsourcefile(item)
        if not path or os.path.commonpath(("/snapshot", os.path.realpath(path))) != "/snapshot":
            raise ValueError("test is not defined in snapshot")


def execute(ids):
    sys.path.insert(0, "/snapshot")
    if os.path.isdir("/snapshot/src"):
        sys.path.insert(0, "/snapshot/src")
    capture = BoundedOutput()
    observations = []
    with contextlib.redirect_stdout(capture), contextlib.redirect_stderr(capture):
        for name in ids:
            loader = unittest.TestLoader()
            suite = loader.loadTestsFromName(name)
            cases = list(flatten(suite))
            if loader.errors or len(cases) != 1 or cases[0].id() != name:
                raise ValueError("test ID did not resolve uniquely")
            validate_case(cases[0])
            result = unittest.TestResult()
            with warnings.catch_warnings():
                warnings.simplefilter("error", DeprecationWarning)
                warnings.simplefilter("error", RuntimeWarning)
                suite.run(result)
            if (
                result.testsRun != 1
                or result.skipped
                or result.expectedFailures
                or result.unexpectedSuccesses
                or result.errors
                or result.shouldStop
            ):
                raise ValueError("test execution incomplete")
            observations.append({"id": name, "outcome": "failed" if result.failures else "passed"})
        if capture.exceeded:
            raise ValueError("test output exceeded limit")
    return observations


def main():
    ids = json.load(sys.stdin)
    observations = execute(ids)
    print(
        json.dumps(
            {"format": "hypertrial-unittest/1", "tests": observations}, separators=(",", ":")
        )
    )


if __name__ == "__main__":
    main()
