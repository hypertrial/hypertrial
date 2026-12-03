"""Run one approved native Audit test through the ordinary isolated worker."""

import json
import re
from pathlib import Path

TEST_PATH = ".mentat/verification/audit/test_reproduction.py"
_NAME = r"[A-Za-z_][A-Za-z0-9_]*"
_TEST = r"test_[A-Za-z0-9_]+"


def valid_case(framework: str, case: str) -> bool:
    if not isinstance(case, str):
        return False
    if framework == "unittest":
        return re.fullmatch(rf"{_NAME}\.{_TEST}", case) is not None
    if framework == "pytest":
        return re.fullmatch(rf"(?:{_NAME}::)?{_TEST}", case) is not None
    return False


# The test is arbitrary native code; the worker, not this adapter, is the boundary.
_ADAPTER = r'''
import contextlib
import hashlib
import importlib.util
import json
import os
import sys
import tempfile
import traceback
import unittest
from pathlib import Path
from unittest import _log

root = Path.cwd().resolve()
path = root / ".mentat/verification/audit/test_reproduction.py"
unittest_assertion_sources = {Path(module.__file__).resolve() for module in (unittest.case, _log)}
framework, case, expected = sys.argv[1:4]
result = {"status": "incomplete", "framework": framework, "case": case,
          "artifact_sha256": expected, "reason": "test did not complete"}

def assertion_line(exc, tb, method):
    if not isinstance(exc, AssertionError):
        return None
    # An error from application code can propagate through the selected test.
    # Only the test itself and standard unittest assertion helpers may raise it.
    for frame in reversed(traceback.extract_tb(tb)):
        source = Path(frame.filename).resolve()
        if source == path and frame.name == method:
            return frame.lineno
        if source not in unittest_assertion_sources:
            break
    return None

try:
    if hashlib.sha256(path.read_bytes()).hexdigest() != expected:
        raise ValueError("artifact digest mismatch")
    if framework == "pytest":
        os.environ["PYTEST_DISABLE_PLUGIN_AUTOLOAD"] = "1"
        os.environ.pop("PYTEST_ADDOPTS", None)
        os.environ.pop("PYTEST_PLUGINS", None)
        import pytest
    sys.path[:0] = [str(root), str(root / "src")]
    with tempfile.TemporaryFile(mode="w+") as output, contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
        if framework == "unittest":
            spec = importlib.util.spec_from_file_location("mentat_audit_test", path)
            module = importlib.util.module_from_spec(spec)
            sys.modules[spec.name] = module
            spec.loader.exec_module(module)
            cls, method = case.split(".")
            test_class = getattr(module, cls)
            if not isinstance(test_class, type) or not issubclass(test_class, unittest.TestCase):
                raise ValueError("selected class is not a unittest TestCase")
            test = test_class(method)
            class Result(unittest.TestResult):
                line = None
                def addFailure(self, test, err):
                    self.line = assertion_line(err[1], err[2], method)
                    super().addFailure(test, err)
            outcome = Result()
            unittest.TestSuite([test]).run(outcome)
            if outcome.testsRun == 1 and not (outcome.errors or outcome.skipped or outcome.expectedFailures or outcome.unexpectedSuccesses):
                if not outcome.failures:
                    result = {**result, "status": "passed"}
                elif len(outcome.failures) == 1 and outcome.line:
                    result = {**result, "status": "assertion-failed", "assertion_line": outcome.line}
        else:
            class Plugin:
                items = []
                reports = []
                line = None
                def pytest_collection_finish(self, session):
                    self.items = list(session.items)
                @pytest.hookimpl(hookwrapper=True)
                def pytest_runtest_makereport(self, item, call):
                    report = (yield).get_result()
                    self.reports.append(report)
                    if call.when == "call" and call.excinfo is not None:
                        self.line = assertion_line(call.excinfo.value, call.excinfo.tb, case.split("::")[-1])
            plugin = Plugin()
            code = pytest.main(["-c", os.devnull, "--noconftest", "--rootdir", str(root),
                                str(path) + "::" + case], plugins=[plugin])
            reports = plugin.reports
            identity = (len(plugin.items) == 1 and Path(str(plugin.items[0].path)).resolve() == path
                        and plugin.items[0].nodeid.split("::")[1:] == case.split("::"))
            phases = [report.when for report in reports]
            clean = identity and phases == ["setup", "call", "teardown"] and not any(
                report.skipped or hasattr(report, "wasxfail") for report in reports)
            if clean and reports[0].passed and reports[2].passed:
                if code == 0 and reports[1].passed:
                    result = {**result, "status": "passed"}
                elif code == 1 and reports[1].failed and plugin.line:
                    result = {**result, "status": "assertion-failed", "assertion_line": plugin.line}
except BaseException:
    pass
if result["status"] != "incomplete":
    result.pop("reason", None)
print(json.dumps(result), file=sys.__stdout__, flush=True)
'''


def run_native_case(worker, repo: Path, revision: str, *, framework: str, case: str,
                    artifact_sha256: str, timeout_seconds: int) -> dict:
    base: dict = {"revision": revision, "framework": framework, "case": case,
                  "artifact_sha256": artifact_sha256}

    def incomplete(reason: str) -> dict:
        return {**base, "status": "incomplete", "reason": reason}

    if (not valid_case(framework, case) or not isinstance(artifact_sha256, str)
            or not re.fullmatch(r"[0-9a-f]{64}", artifact_sha256)
            or not isinstance(revision, str) or not re.fullmatch(r"[0-9a-f]{40,64}", revision)
            or type(timeout_seconds) is not int or not 1 <= timeout_seconds <= 7200):
        return incomplete("invalid native test request")
    try:
        response = worker.run(repo, revision, ["python3", "-I", "-c", _ADAPTER,
                              framework, case, artifact_sha256], timeout_seconds=timeout_seconds)
    except (OSError, RuntimeError, TimeoutError, ValueError):
        return incomplete("worker execution failed")
    if not isinstance(response, dict):
        return incomplete("invalid worker response")
    tools = response.get("tools")
    if not isinstance(tools, dict) or not tools:
        return incomplete("worker tool identity unavailable")
    base["tools"] = tools
    stdout, stderr = response.get("stdout"), response.get("stderr")
    if (response.get("revision") != revision or response.get("status") != "succeeded"
            or type(response.get("returncode")) is not int or response["returncode"] != 0
            or not isinstance(stdout, str) or len(stdout) > 65536
            or not isinstance(stderr, str) or len(stderr) > 65536 or stderr.strip()):
        return incomplete("worker did not return a valid completed result")
    def unique_object(pairs):
        value = {}
        for key, item in pairs:
            if key in value:
                raise ValueError("duplicate key")
            value[key] = item
        return value

    try:
        result = json.loads(stdout, object_pairs_hook=unique_object)
    except (ValueError, RecursionError):
        return incomplete("invalid adapter output")
    if (not isinstance(result, dict) or result.get("framework") != framework
            or result.get("case") != case or result.get("artifact_sha256") != artifact_sha256):
        return incomplete("adapter identity mismatch")
    status = result.get("status")
    expected_keys = {"status", "framework", "case", "artifact_sha256"}
    if status == "assertion-failed":
        expected_keys.add("assertion_line")
        if type(result.get("assertion_line")) is not int or result["assertion_line"] < 1:
            return incomplete("invalid assertion location")
    elif status == "incomplete":
        expected_keys.add("reason")
        if not isinstance(result.get("reason"), str) or not result["reason"]:
            return incomplete("invalid incomplete result")
    elif status != "passed":
        return incomplete("invalid adapter status")
    if set(result) != expected_keys:
        return incomplete("invalid adapter schema")
    return {**base, **{key: result[key] for key in ("status", "assertion_line", "reason") if key in result}}
