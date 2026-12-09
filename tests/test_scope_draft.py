import hashlib
import json
import subprocess
from pathlib import Path

import pytest

from mentat import image, scope, scope_draft, workspace

IMAGE = "sha256:" + "a" * 64
NOTES = "openspec/specs/exchange/spec.md"
RULES = {
    "XCHG-001": "Matching follows the venue's price and sequence priority.",
    "XCHG-002": "Cancels remove only resting orders.",
}
CONTRACT = "# Exchange contract\n\n| Rule | Requirement |\n| --- | --- |\n" + "".join(
    f"| {rule} | {text} |\n" for rule, text in RULES.items()
)
PLAN = [["sh", "scripts/run-suite.sh", "x001"], ["sh", "scripts/run-suite.sh", "x002"]]
SUMMARY = "Exchange coverage audit"

pytestmark = pytest.mark.usefixtures("builds")


def git(repo, *args):
    identity = [
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
    ]
    return subprocess.run(
        ["git", "-C", str(repo), *identity, *args], check=True, capture_output=True, text=True
    ).stdout.strip()


def tree_digest(root: Path) -> dict[str, str]:
    """Every file and directory in the copy, keyed by relative path; .git is skipped."""
    entries = {}
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root)
        if relative.parts[0] == ".git":
            continue
        entries[str(relative)] = (
            "dir" if path.is_dir() else hashlib.sha256(path.read_bytes()).hexdigest()
        )
    return entries


@pytest.fixture
def builds(monkeypatch):
    def fake_build(repo, rev):
        digest = hashlib.sha256(image.committed_dockerfile(repo, rev)).hexdigest()
        return {
            "imageId": IMAGE,
            "dockerfileSha256": digest,
            "revision": rev,
            "logTail": "fake build",
        }

    monkeypatch.setattr(image, "build", fake_build)


@pytest.fixture(autouse=True)
def ready(monkeypatch):
    monkeypatch.setattr(
        scope_draft,
        "claude_status",
        lambda: {"installed": True, "signedIn": True, "model": "claude-haiku-5-5", "detail": "Signed in to Claude"},
    )


class FakeAgent:
    """Stands in for ClaudeAgent: returns one canned answer and records each call."""

    def __init__(self, answer: dict) -> None:
        self.answer = answer
        self.calls: list[dict] = []

    def run(self, repo, job, output_dir, *, timeout_seconds):
        self.calls.append(
            {"repo": repo, "job": job, "output": output_dir, "timeout": timeout_seconds}
        )
        return self.answer


def succeeded(changes: list[dict]) -> dict:
    return {
        "status": "succeeded",
        "result": {
            "schema_version": 1,
            "decision": "accept",
            "summary": "draft",
            "requirements": [],
            "claims": [],
            "findings": [],
            "verification_requests": [],
            "defects": [],
            "changes": changes,
        },
        "events": [
            {
                "type": "message.completed",
                "usage": {"input_tokens": 1200, "output_tokens": 300, "cache_creation_input_tokens": 0,
                          "cache_read_input_tokens": 0},
            }
        ],
        "session_id": "msg_1",
        "model": "claude-haiku-5-5",
        "backend": "claude",
    }


def write(content: str, path: str = scope_draft.PATH, operation: str = "write") -> dict:
    return {"path": path, "operation": operation, "content": content}


def manifest() -> dict:
    return {
        "version": 1,
        "notes_path": NOTES,
        "components": [
            {"id": "engine", "paths": ["src/engine.rs"]},
            {"id": "book", "paths": ["src/book.rs"]},
            {"id": "contract", "paths": ["docs/contract.md"]},
        ],
        "obligations": [
            {
                "id": "XCHG-001",
                "statement": RULES["XCHG-001"],
                "source": "docs/contract.md",
                "components": ["engine"],
                "depends_on": [],
                "assumptions": [],
                "checks": [PLAN[0]],
            },
            {
                "id": "XCHG-002",
                "statement": RULES["XCHG-002"],
                "source": "docs/contract.md",
                "components": ["book"],
                "depends_on": [],
                "assumptions": [],
                "checks": [PLAN[1]],
            },
        ],
    }


def scope_form(**changes) -> dict:
    return {"summary": SUMMARY, "plan": PLAN, "manifest": manifest(), "requirements": [], **changes}


GOOD = json.dumps(scope_form())
REQUIREMENT_BAD_AREA = {"area": "bogus", "statement": "Orders persist.", "origin": "intended"}
UPPER_ID = "22222222-2222-4222-8222-22222222222A"
ASTRAL = "\U0001F600"


def requirement(**changes) -> dict:
    return {"area": "functional", "statement": "Orders persist.", "origin": "intended", **changes}


def with_witness(exit_code: int) -> dict:
    form = scope_form()
    form["manifest"]["obligations"][0]["witness"] = {
        "command": PLAN[0], "exit_code": exit_code, "stdout_line": "FAILED XCHG-001"
    }
    return form

ANSWERS = [
    pytest.param(succeeded([]), id="no change"),
    pytest.param(succeeded([write(GOOD), write(GOOD)]), id="two changes"),
    pytest.param(succeeded([write(GOOD, path="Makefile")]), id="wrong path"),
    pytest.param(succeeded([write(GOOD, operation="delete")]), id="delete operation"),
    pytest.param(succeeded([write("{")]), id="content is not JSON"),
    pytest.param(succeeded([write("[]")]), id="content is not an object"),
    pytest.param(succeeded([write(json.dumps({**scope_form(), "extra": 1}))]), id="extra key"),
    pytest.param(
        succeeded([write(json.dumps(scope_form(requirements=[REQUIREMENT_BAD_AREA])))]),
        id="requirement area outside the schema",
    ),
    pytest.param(succeeded([write(json.dumps(with_witness(0)))]), id="witness exit code 0"),
    pytest.param(
        succeeded([write(json.dumps(scope_form(requirements=[requirement(id=UPPER_ID)])))]),
        id="uppercase requirement id",
    ),
    pytest.param(
        succeeded([write(json.dumps(scope_form(requirements=[requirement(statement=ASTRAL * 501)])))]),
        id="astral statement over 1000 UTF-16 units",
    ),
    pytest.param(
        {
            "status": "failed",
            "error": "response stopped without end_turn: max_tokens",
            "events": [],
            "session_id": None,
            "model": "claude-haiku-5-5",
            "backend": "claude",
        },
        id="agent failed",
    ),
]


def make_exchange(path: Path, extra: dict[str, str] | None = None) -> Path:
    path.mkdir(parents=True)
    git(path, "init", "-q", "-b", "main")
    files = {
        "src/engine.rs": "fn engine() {}\n",
        "src/book.rs": "fn book() {}\n",
        "docs/contract.md": CONTRACT,
        **(extra or {}),
    }
    for name, text in files.items():
        (path / name).parent.mkdir(parents=True, exist_ok=True)
        (path / name).write_text(text)
    git(path, "add", "-A")
    git(path, "commit", "-qm", "exchange")
    return path


def make_workspace(tmp_path: Path, extra: dict[str, str] | None = None) -> tuple[Path, str, Path]:
    state = tmp_path / "state"
    wid = workspace.create(state, make_exchange(tmp_path / "src", extra), "rust")["workspaceId"]
    return state, wid, Path(workspace.get(state, wid)["copy"])


def test_valid_answer_is_stored_as_valid(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    agent = FakeAgent(succeeded([write(GOOD)]))

    result = scope_draft.run(state, wid, "op-1", agent=agent)

    head = git(copy, "rev-parse", "HEAD")
    assert result == {
        "workspaceId": wid,
        "status": "valid",
        "errors": [],
        "revision": head,
        "tokens": 1500,
    }
    stored = scope.draft(state, wid)
    assert (
        stored["operationId"] == "op-1" and stored["status"] == "valid" and stored["errors"] == []
    )
    assert stored["revision"] == head
    assert stored["agent"]["backend"] == "claude" and stored["agent"]["model"] == "claude-haiku-5-5"
    assert stored["agent"]["tokens"] == 1500
    assert all("requirement_id" in o for o in stored["form"]["manifest"]["obligations"])
    job = agent.calls[0]
    assert job["job"]["kind"] == "scope_draft" and job["job"]["payload"]["purpose"] == "generator"
    assert job["timeout"] == 900 and job["repo"] == copy
    assert job["output"] == workspace.record_path(state, wid).parent / "draft-agent" / "op-1"


def test_semantic_error_is_kept_in_the_stored_draft(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    form = scope_form()
    form["manifest"]["obligations"][1]["statement"] = "Cancels remove everything."
    agent = FakeAgent(succeeded([write(json.dumps(form))]))

    result = scope_draft.run(state, wid, "op-2", agent=agent)

    assert result["status"] == "invalid" and len(result["errors"]) == 1
    assert "XCHG-002" in result["errors"][0]
    stored = scope.draft(state, wid)
    assert stored["status"] == "invalid" and stored["errors"] == result["errors"]


def test_draft_keeps_at_most_200_errors_and_counts_the_rest(tmp_path, monkeypatch):
    state, wid, _ = make_workspace(tmp_path)
    errors = [f"error {number}" for number in range(250)]
    monkeypatch.setattr(scope, "validate_form", lambda state, wid, form: (form, errors))

    result = scope_draft.run(state, wid, "op-many", agent=FakeAgent(succeeded([write(GOOD)])))

    assert len(result["errors"]) == 200
    assert result["errors"][:199] == errors[:199] and result["errors"][-1] == "... and 51 more errors"
    assert scope.draft(state, wid)["errors"] == result["errors"]


@pytest.mark.parametrize("answer", ANSWERS)
def test_shape_invalid_answer_fails_and_keeps_the_previous_draft(tmp_path, answer):
    state, wid, _ = make_workspace(tmp_path)
    scope_draft.run(state, wid, "op-good", agent=FakeAgent(succeeded([write(GOOD)])))
    before = scope.draft(state, wid)

    with pytest.raises(ValueError, match="The agent returned no usable draft"):
        scope_draft.run(state, wid, "op-bad", agent=FakeAgent(answer))

    assert scope.draft(state, wid) == before


def test_prompt_lists_tracked_files_rules_and_text_in_priority_order(tmp_path):
    state, wid, copy = make_workspace(
        tmp_path, {"README.md": "# Exchange\n", "scripts/run-suite.sh": "echo run\n"}
    )
    head = workspace.get(state, wid)["head"]

    text = scope_draft.prompt(copy, head)

    for path in ("src/engine.rs", "docs/contract.md", "README.md", "scripts/run-suite.sh"):
        assert f"\n{path}\n" in text  # one line of the tracked list
    assert "One obligation per rule" in text
    assert "copied verbatim from exactly one place" in text
    assert (
        "Propose a witness only when the source names a test whose FAILED line is certain" in text
    )
    assert "=== docs/contract.md ===\n" + CONTRACT in text
    assert text.index("=== docs/contract.md ===") < text.index("=== src/engine.rs ===")
    assert text.index("=== README.md ===") < text.index("=== scripts/run-suite.sh ===")
    assert text.index("=== scripts/run-suite.sh ===") < text.index("=== src/book.rs ===")


def test_prompt_names_files_over_the_limit_and_stops_at_the_budget(tmp_path):
    extra = {"src/huge.rs": "x" * 100_001}
    extra.update({f"src/part{i}.rs": f"// part {i}\n" + "y" * 90_000 for i in range(5)})
    state, wid, copy = make_workspace(tmp_path, extra)
    head = workspace.get(state, wid)["head"]

    text = scope_draft.prompt(copy, head)

    assert "src/huge.rs (over 100 KB)" in text and "x" * 1000 not in text
    assert "=== src/part3.rs ===" in text
    assert "=== src/part4.rs ===" not in text
    assert "src/part4.rs (over the 400,000-byte budget)" in text


def test_draft_never_writes_the_copy_or_the_scope(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    head = git(copy, "rev-parse", "HEAD")
    before = tree_digest(copy)

    scope_draft.run(state, wid, "op-1", agent=FakeAgent(succeeded([write(GOOD)])))

    assert git(copy, "rev-parse", "HEAD") == head
    assert git(copy, "status", "--porcelain") == ""
    assert tree_digest(copy) == before
    assert scope.current_form(state, wid) is None


def test_claude_not_signed_in_is_refused_before_the_agent_runs(tmp_path, monkeypatch):
    state, wid, _ = make_workspace(tmp_path)
    monkeypatch.setattr(
        scope_draft,
        "claude_status",
        lambda: {"installed": True, "signedIn": False, "model": "claude-haiku-5-5",
                 "detail": "Not signed in: run Sign In to Claude"},
    )
    agent = FakeAgent(succeeded([write(GOOD)]))

    with pytest.raises(workspace.WorkspaceError, match="Not signed in: run Sign In to Claude") as caught:
        scope_draft.run(state, wid, "op-1", agent=agent)

    assert caught.value.code == "invalid_request"
    assert agent.calls == []


def test_dirty_copy_is_refused_before_the_agent_runs(tmp_path):
    state, wid, copy = make_workspace(tmp_path)
    (copy / "notes.txt").write_text("uncommitted\n")
    agent = FakeAgent(succeeded([write(GOOD)]))

    with pytest.raises(workspace.WorkspaceError) as caught:
        scope_draft.run(state, wid, "op-1", agent=agent)

    assert caught.value.code == "invalid_request"
    assert agent.calls == []


class MovingAgent(FakeAgent):
    """Commits to the copy while it answers, as a concurrent change to HEAD would."""

    def run(self, repo, job, output_dir, *, timeout_seconds):
        (repo / "src" / "engine.rs").write_text("fn moved() {}\n")
        git(repo, "commit", "-qam", "move HEAD")
        return super().run(repo, job, output_dir, timeout_seconds=timeout_seconds)


def test_head_moving_during_the_draft_keeps_the_previous_draft(tmp_path):
    state, wid, _ = make_workspace(tmp_path)
    scope_draft.run(state, wid, "op-good", agent=FakeAgent(succeeded([write(GOOD)])))
    before = scope.draft(state, wid)

    with pytest.raises(workspace.WorkspaceError, match="The copy changed while the draft ran; draft again"):
        scope_draft.run(state, wid, "op-moved", agent=MovingAgent(succeeded([write(GOOD)])))

    assert scope.draft(state, wid) == before


def test_large_path_list_counts_against_the_budget(tmp_path):
    extra = {f"src/{'n' * 150}{number:04}.rs": "fn n() {}\n" for number in range(3000)}
    state, wid, copy = make_workspace(tmp_path, extra)
    head = workspace.get(state, wid)["head"]

    text = scope_draft.prompt(copy, head)

    assert len(text.encode()) < scope_draft.BUDGET + 10_000
    assert "... and " in text and " more not listed" in text
    assert "=== docs/contract.md ===" not in text
    assert "src/engine.rs (over the 400,000-byte budget)" not in text  # the count replaces the names
