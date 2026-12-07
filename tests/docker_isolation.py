"""Keeps unit tests off the Docker engine and gates the real-runner tests.

Loaded as a pytest plugin (`-p docker_isolation` in pyproject.toml). It is not a checker input,
so it can change without the verify-worker gate.
"""

import os

import pytest


def pytest_collection_modifyitems(config, items):
    """Docker tests run only under scripts/verify-docker, which sets MENTAT_REQUIRE_DOCKER."""
    if os.environ.get("MENTAT_REQUIRE_DOCKER") == "1":
        return
    skip = pytest.mark.skip(reason="needs the real Docker runner; run scripts/verify-docker")
    for item in items:
        if item.get_closest_marker("docker"):
            item.add_marker(skip)


def _no_host_command(self, argv, **_):
    # The worker's `docker start -a -i` runs here, not through the engine fake; fail like a missing binary.
    raise OSError(f"unit tests do not run host commands: {argv[0]}")


def _colima_not_installed(argv, timeout):
    return 127, b"", b"unit tests do not run colima"


@pytest.fixture(autouse=True)
def fake_runner(request, tmp_path_factory, monkeypatch):
    """Unit tests never reach a Docker engine or colima: every module that imports the engine gets fakes.FakeEngine."""
    if request.node.get_closest_marker("docker") or request.node.get_closest_marker("unfaked_docker"):
        return
    from fakes import FAKE_CONTEXT, FakeEngine

    from mentat import colima, image, runner, worker_docker

    engine = FakeEngine(tmp_path_factory.mktemp("engine"))
    # The VM probe needs a live Colima; the real probe is exercised by its own tests.
    monkeypatch.setattr(worker_docker, "runner_unshared", lambda: None)
    monkeypatch.setattr(worker_docker.DockerWorker, "_execute", _no_host_command)
    monkeypatch.setattr(colima, "_run", _colima_not_installed)
    # worker_docker and image import the engine helpers by name, so patch their bindings too.
    for module in (runner, image, worker_docker):
        monkeypatch.setattr(module, "local_context", lambda: FAKE_CONTEXT, raising=False)
        monkeypatch.setattr(module, "docker", engine, raising=False)
