"""Opt-in local pytest timing report for serial and xdist runs."""

import json
import os
import resource
import sys
import time

import pytest


def pytest_addoption(parser):
    parser.addoption("--mentat-timings", metavar="PATH", help="Write test and worker timings as JSONL")


def pytest_configure(config):
    path = config.getoption("--mentat-timings")
    if path:
        config.pluginmanager.register(Timings(config, path))


class Timings:
    def __init__(self, config, path):
        self.config = config
        self.path = path
        self.started = time.time()
        self.output = None
        self.worker = hasattr(config, "workerinput")

    def pytest_sessionstart(self):
        if not self.worker:
            try:
                self.output = open(
                    self.path, "x", encoding="utf-8",
                    opener=lambda path, flags: os.open(path, flags, 0o600),
                )
            except OSError as exc:
                raise pytest.UsageError(f"Cannot create timing report: {exc}") from exc

    def _emit(self, payload):
        if self.output is not None:
            self.output.write(json.dumps(payload, separators=(",", ":")) + "\n")

    def pytest_runtest_logreport(self, report):
        if self.worker:
            return
        payload = {
            "event": "test", "nodeid": report.nodeid, "worker": getattr(report, "worker_id", "main"),
            "phase": report.when, "outcome": report.outcome, "start": report.start,
            "stop": report.stop, "seconds": report.duration,
        }
        if hasattr(report, "wasxfail"):
            payload["xfail"] = report.wasxfail
        if report.skipped and isinstance(report.longrepr, tuple):
            payload["skip_reason"] = report.longrepr[2]
        self._emit(payload)

    @pytest.hookimpl(optionalhook=True)
    def pytest_testnodedown(self, node, error):
        summary = getattr(node, "workeroutput", {}).get("mentat_timings")
        if summary:
            self._emit({**summary, "worker": node.gateway.id})

    @pytest.hookimpl(tryfirst=True)
    def pytest_sessionfinish(self, exitstatus):
        rss = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        summary = {
            "event": "worker", "start": self.started, "stop": time.time(),
            "peak_rss_bytes": rss if sys.platform == "darwin" else rss * 1024,
            "exitstatus": int(exitstatus),
        }
        if self.worker:
            self.config.workeroutput["mentat_timings"] = summary
        else:
            self._emit({**summary, "worker": "main"})
            if self.output:
                self.output.close()
