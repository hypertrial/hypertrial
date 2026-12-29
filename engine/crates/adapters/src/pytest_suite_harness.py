"""Run selected pytest cases or the full snapshot suite in the isolated runner."""

import contextlib
import io
import json
import os
import sys

# The image owns pytest. Ignore ambient entry-point plugins and target configuration.
os.environ["PYTEST_DISABLE_PLUGIN_AUTOLOAD"] = "1"
os.environ["PYTHONDONTWRITEBYTECODE"] = "1"
import pytest  # noqa: E402

sys.path.insert(0, "/snapshot")
if os.path.isdir("/snapshot/src"):
    sys.path.insert(0, "/snapshot/src")


class BoundedOutput(io.TextIOBase):
    def __init__(self):
        self.size = 0
        self.exceeded = False

    def write(self, text):
        self.size += len(text.encode("utf-8", errors="replace"))
        self.exceeded |= self.size > 65536
        return len(text)


class Observer:
    def __init__(self, ids):
        self.ids = ids
        self.collected = []
        self.reports = []
        self.collection_errors = False
        self.assertion_failures = set()
        self.deselected = False
        self.final_collection = None
        self.final_count = None

    def pytest_collection_modifyitems(self, items):
        for item in items:
            path = os.path.realpath(str(item.path))
            if os.path.commonpath(("/snapshot", path)) != "/snapshot":
                raise ValueError("case is outside the snapshot")
            self.collected.append(item.nodeid)

    def pytest_collectreport(self, report):
        self.collection_errors |= report.failed or report.skipped

    def pytest_deselected(self, items):
        self.deselected |= bool(items)

    def pytest_collection_finish(self, session):
        self.final_collection = [item.nodeid for item in session.items]

    def pytest_sessionfinish(self, session):
        self.final_count = session.testscollected

    @pytest.hookimpl(hookwrapper=True)
    def pytest_runtest_makereport(self, item, call):
        if call.when == "call" and call.excinfo is not None:
            if isinstance(call.excinfo.value, AssertionError):
                self.assertion_failures.add(item.nodeid)
        yield

    def pytest_runtest_logreport(self, report):
        self.reports.append(
            (report.nodeid, report.when, report.outcome, hasattr(report, "wasxfail"))
        )


def execute(ids):
    capture = BoundedOutput()
    observer = Observer(ids)
    full_suite = ids == ["@all"]
    selection = ["/snapshot"] if full_suite else ["/snapshot/" + name for name in ids]
    plugins = ["-p", "hypothesis.extra.pytestplugin"] if full_suite else []
    with contextlib.redirect_stdout(capture), contextlib.redirect_stderr(capture):
        status = pytest.main(
            ["-q", "-p", "no:cacheprovider", "--rootdir=/snapshot", "-c", "/dev/null"]
            + plugins
            + selection,
            plugins=[observer],
        )
    if (
        status not in (0, 1)
        or capture.exceeded
        or observer.collection_errors
        or observer.deselected
    ):
        raise ValueError("pytest collection or execution incomplete")
    cases = observer.collected if full_suite else ids
    if (
        not cases
        or len(cases) > 4096
        or len(set(cases)) != len(cases)
        or observer.collected != cases
        or observer.final_collection != cases
        or observer.final_count != len(cases)
        or len(observer.reports) != 3 * len(cases)
    ):
        raise ValueError("pytest cases do not match the request")
    result = []
    for index, case in enumerate(cases):
        rows = observer.reports[3 * index : 3 * index + 3]
        if (
            [row[0] for row in rows] != [case] * 3
            or [row[1] for row in rows] != ["setup", "call", "teardown"]
            or rows[0][2] != "passed"
            or rows[2][2] != "passed"
            or rows[1][2] not in ("passed", "failed")
            or any(row[3] for row in rows)
            or (rows[1][2] == "failed" and case not in observer.assertion_failures)
        ):
            raise ValueError("pytest case did not complete")
        result.append({"id": case, "outcome": rows[1][2]})
    if status != int(any(row["outcome"] == "failed" for row in result)):
        raise ValueError("pytest session status does not match case outcomes")
    return result


def main():
    ids = json.load(sys.stdin)
    print(
        json.dumps({"format": "hypertrial-pytest/1", "tests": execute(ids)}, separators=(",", ":"))
    )


if __name__ == "__main__":
    main()
