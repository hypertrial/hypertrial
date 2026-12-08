"""Coordinator.wait_idle: the worker tasks that outlive run() are reported until they exit, and the wait is bounded by the
caller's timeout. The worker here ignores cancel, so it runs until the test releases it, past the five-second wait that
run() gives its cancelled tasks. No model, Docker or GitHub is called.
"""

import threading
from concurrent.futures import ThreadPoolExecutor

from mentat.autonomy import Coordinator
from mentat.autonomy_state import Store


def coordinator(tmp_path):
    return Coordinator(tmp_path, Store(tmp_path / "state.sqlite"), object(), object(), object())


def test_wait_idle_is_true_when_no_worker_task_is_left(tmp_path):
    assert coordinator(tmp_path).wait_idle(0) is True


def test_wait_idle_reports_a_worker_that_ignores_cancel_until_it_exits(tmp_path):
    release = threading.Event()
    controller = coordinator(tmp_path)
    with ThreadPoolExecutor(max_workers=1) as pool:
        controller._pending_tasks = [pool.submit(release.wait, 30)]
        assert controller.wait_idle(0.05) is False
        release.set()
        assert controller.wait_idle(5) is True
