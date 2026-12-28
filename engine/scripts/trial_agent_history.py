"""Exercise synthetic agent review of eight pinned commits through the production CLI.

Run only against the fixture made by vm_history_has_real_checks_empty_commits_regression_and_resume.
The program executes synthetic target code inside the configured runner and uses no model provider.
"""

import argparse
import hashlib
import json
import shutil
import subprocess
from pathlib import Path


def read_json(path):
    return json.loads(path.read_text())


def digests(root):
    return {
        str(p.relative_to(root)): hashlib.sha256(p.read_bytes()).hexdigest()
        for p in root.rglob("*")
        if p.is_file()
    }


def main():
    if not __debug__:
        raise RuntimeError("assertions must be enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture", type=Path, required=True)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--image", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--moves", action="store_true", help="exercise the move-candidate API")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    root = output / "history"
    shutil.copytree(args.fixture.resolve(), root)
    cli = str(args.cli.resolve())
    revs = read_json(root / "revisions.json")
    summary = read_json(root / "summary.json")
    scenario_path = root / "scenario.json"
    scenario = (
        read_json(scenario_path) if scenario_path.exists() else {"supported_regression": False}
    )
    supported = scenario["supported_regression"]
    assert len(revs) == 8 and len(set(revs)) == 8 and len(summary) == 7
    assert all(row["synthetic"] is True for row in summary)
    state = root / "state"
    target = "waiting-queue"
    original = digests(state)

    def head(i):
        return (state / "targets" / target / "revisions" / revs[i] / "HEAD").read_text().split()[0]

    def execute(command, request=None, success=True, timeout=180, expected_error=None):
        proc = subprocess.run(
            [cli, *map(str, command)],
            input=None if request is None else json.dumps(request),
            text=True,
            capture_output=True,
            timeout=timeout,
            check=False,
        )
        assert (proc.returncode == 0) == success, (command[0], proc.stderr[:500])
        if not success:
            assert proc.returncode == 1 and not proc.stdout
            error = json.loads(proc.stderr)
            assert error["format"] == "hypertrial-review/1"
            assert error["error"] == expected_error, error
            return
        return json.loads(proc.stdout)

    def scope(i, network=None, tree=None, repo=False):
        return [
            state,
            target,
            revs[i],
            network or head(i),
            "--repo" if repo else "--snapshot",
            root / "repo" if repo else root / "trees" / revs[i if tree is None else tree],
        ]

    def api(
        i,
        operation="get_guarantees",
        *,
        success=True,
        network=None,
        tree=None,
        repo=False,
        expected_error=None,
        **fields,
    ):
        value = execute(
            ["api", *scope(i, network, tree, repo)],
            dict(format="hypertrial-review/1", operation=operation, **fields),
            success=success,
            expected_error=expected_error,
        )
        if success:
            assert value["revision"] == revs[i] and value["network"] == head(i)
            assert value["permitted_to_block"] is False and value["owner_session"] is False
        return value

    assert digests(root / "trees" / revs[0]) == digests(root / "trees" / revs[1])
    assert digests(root / "trees" / revs[1]) == digests(root / "trees" / revs[2])
    for i in range(8):
        view = api(i)
        claims = view["data"]["claims"]
        assert claims
        for cid, claim in claims.items():
            detail = api(i, "get_evidence", claim=cid)["data"]
            assert detail["claim"] == claim and cid in detail["records"]
            assert claim["personal_approval"] is False
        history = api(i, "replay_history")["data"]
        assert history["basis"] == "stored_reports_only" and history["rerun"] is False
        assert [entry["revision"] for entry in history["entries"]] == revs[: i + 1]
        assert all(later not in json.dumps(history) for later in revs[i + 1 :])
        if args.moves and i:
            moves = api(i, "get_move_candidates", repo=True)["data"]
            assert moves["parent_revision"] == revs[i - 1]
            assert moves["parent_network"] == head(i - 1)
            assert moves["semantic_equivalence_established"] is False
            assert moves["approval_carried"] is False
            assert isinstance(moves["entries"], list)
        print(f"PASS agent inspected revision {i} and its evidence", flush=True)
    api(
        3,
        success=False,
        network="b" * 64,
        expected_error="network pin does not match current head for this revision",
    )
    api(
        3,
        success=False,
        tree=0,
        expected_error="source snapshot does not match the reviewed network",
    )
    bug = api(3)
    if args.moves:
        api(
            0, "get_move_candidates", repo=True, success=False, expected_error="missing predecessor"
        )
        api(
            3,
            "get_move_candidates",
            success=False,
            expected_error="move comparison requires --repo",
        )
    if supported:
        assert not bug["holds"], bug["holds"]
        assert "missing_sources" in api(5)["holds"]
        assert "missing_sources" not in api(6)["holds"]
    else:
        assert "missing_sources" in bug["holds"]
    assert all(not c["personal_approval"] for c in bug["data"]["claims"].values())
    two_cases = scenario.get("two_cases", False)
    pairs = [
        (finding["claim"], item)
        for finding in bug["data"]["findings"]
        if finding["kind"] == "behavior_changed"
        for item in finding["checks"]
    ]
    if two_cases:
        # Bind fixes and priorities to the actual checks, independent of finding order.
        assert len(pairs) == len(set(pairs)) == 2, pairs
        by_capacity = {}
        for candidate_claim, candidate_check in pairs:
            records = api(3, "get_evidence", claim=candidate_claim)["data"]["records"]
            steps = records[candidate_check]["body"]["steps"]
            capacity = steps[0]["call"]["args"]
            assert capacity in ([1], [2]), capacity
            capacity = capacity[0]
            assert capacity not in by_capacity and len(steps) == capacity + 2
            assert steps[0]["call"]["operation"] == "WaitingQueue.__init__"
            assert all(step["call"]["operation"] == "WaitingQueue.enqueue" for step in steps[1:])
            assert steps[-1]["expect"] == {"raises": "waiting_queue.QueueFull"}
            assert steps[-1]["observations"] == [{"name": "WaitingQueue.size", "value": capacity}]
            by_capacity[capacity] = (candidate_claim, candidate_check)
        assert set(by_capacity) == {1, 2}
        claim, check = by_capacity[1]
        other_claim, other_check = by_capacity[2]
        checked_pairs = [by_capacity[1], by_capacity[2]]
    else:
        claim, check = pairs[0]
        checked_pairs = [(claim, check)]
    print("PASS empty commits, wrong pins, missing source and held approval", flush=True)

    good_test = execute(
        [
            "observe-tests",
            "--repo",
            root / "repo",
            "--revision",
            revs[0],
            "--image",
            args.image,
            "test_existing.QueueTests.test_reject_full",
        ]
    )
    bad_test = execute(
        [
            "observe-tests",
            "--repo",
            root / "repo",
            "--revision",
            revs[3],
            "--image",
            args.image,
            "test_existing.QueueTests.test_reject_full",
        ]
    )
    assert good_test["evidence"]["tests"][0]["outcome"] == "passed"
    assert bad_test["evidence"]["tests"][0]["outcome"] == "failed"
    assert good_test["corroborates_claim"] is False and bad_test["corroborates_claim"] is False
    print("PASS existing unittest detects the synthetic changed behavior", flush=True)

    sweep = execute(
        ["sweep", *scope(3), "--image", args.image, "--tier", "deep", "--max-runs", "192"],
        timeout=600,
    )
    assert sweep["status"] == "advisory" and sweep["permitted_to_block"] is False
    repaired = execute(
        ["sweep", *scope(4), "--image", args.image, "--tier", "deep", "--max-runs", "192"],
        timeout=600,
    )
    assert repaired["status"] == "advisory" and repaired["permitted_to_block"] is False
    repaired_findings = api(4)["data"]["findings"]
    for checked_claim, checked_check in checked_pairs:
        selected = [row for row in sweep["observations"] if row["check"] == checked_check]
        assert len(selected) == 1 and selected[0]["result"]["outcome"] == "failed"
        matching = [row for row in repaired["observations"] if row["check"] == checked_check]
        assert len(matching) == 1 and matching[0]["result"]["outcome"] == "passed"
        assert not any(
            item["kind"] == "behavior_changed"
            and item.get("claim") == checked_claim
            and checked_check in item.get("checks", [])
            for item in repaired_findings
        )
    print("PASS agent-drafted checks ran against the changed commit", flush=True)

    def triage(i, c, k):
        return dict(
            format="hypertrial-triage/1",
            target=target,
            revision=revs[i],
            network=head(i),
            claim=c,
            check=k,
            category="code",
            reason="Synthetic capacity regression",
        )

    # No eligible finding exists in the unchanged base, so an accusation cannot create a packet.
    execute(
        ["reproduce", *scope(0), "--image", args.image, "--max-runs", "24"],
        triage(0, claim, check),
        success=False,
        expected_error="no matching behavior change",
    )
    case = output / "case"
    receipt = execute(
        ["reproduce", *scope(3), "--image", args.image, "--max-runs", "24", "--review-dir", case],
        triage(3, claim, check),
        timeout=600,
    )
    assert receipt["status"] == "awaiting_blind_review" and receipt["permitted_to_block"] is False
    case_pin = receipt["case_sha256"]
    disagreement = output / "disagreement"
    shutil.copytree(case, disagreement)

    def stage(path, operation, payload=None, final=None, *, pin=case_pin):
        command = ["review-stage", operation, path, pin]
        if final is not None:
            command.append(final)
        return execute(command, payload)

    def submit(
        path,
        stage_view,
        reviewer,
        verdict,
        blind=False,
        *,
        pin=case_pin,
        impact="moderate",
        fix="Restore the capacity guard",
    ):
        payload = dict(
            reviewer=reviewer,
            evidence=stage_view["evidence"],
            view=stage_view["view_sha256"],
            verdict=verdict,
            impact=impact,
            reasoning="Synthetic isolated assessment",
            suggested_fix=fix,
        )
        if blind:
            payload["blind_attested"] = True
        return stage(path, "record", payload, pin=pin)

    def finish(
        path, second_verdict, *, pin=case_pin, impact="moderate", fix="Restore the capacity guard"
    ):
        first_view = stage(path, "show", pin=pin)
        assert first_view["stage"] == "first" and "first_review" not in first_view["view"]
        second_view = submit(
            path,
            first_view,
            "synthetic-reviewer-1",
            "code_violation",
            True,
            pin=pin,
            impact=impact,
            fix=fix,
        )
        assert second_view["stage"] == "second" and "first_review" in second_view["view"]
        # A restarted coordinator recovers the identical pinned view.
        assert stage(path, "show", pin=pin) == second_view
        final = submit(
            path,
            second_view,
            "synthetic-reviewer-2",
            second_verdict,
            pin=pin,
            impact=impact,
            fix=fix,
        )
        assert final["stage"] == "complete" and final["permitted_to_block"] is False
        verified = stage(path, "verify", final=final["final_sha256"], pin=pin)
        assert verified["final_sha256"] == final["final_sha256"]
        return final

    confirmed = finish(case, "code_violation")
    held = finish(disagreement, "harness_or_mapping")
    second_receipt = None
    second_confirmed = None
    if two_cases:
        second_case = output / "second-case"
        second_receipt = execute(
            [
                "reproduce",
                *scope(3),
                "--image",
                args.image,
                "--max-runs",
                "24",
                "--review-dir",
                second_case,
            ],
            triage(3, other_claim, other_check),
            timeout=600,
        )
        assert second_receipt["status"] == "awaiting_blind_review"
        second_confirmed = finish(
            second_case,
            "code_violation",
            pin=second_receipt["case_sha256"],
            impact="low",
            fix="Restore the full queue size",
        )
        assert second_confirmed["scope"]["holds"] == []
        assert second_confirmed["disposition"]["eligible_for_owner_review"] is True
        assert second_confirmed["disposition"]["priority"] == 4
    assert confirmed["disposition"]["eligible_for_owner_review"] is True
    assert confirmed["disposition"]["priority"] == 3
    assert held["disposition"]["hold"] is not None and held["disposition"]["priority"] is None
    if supported:
        assert confirmed["scope"]["holds"] == []
    else:
        assert confirmed["scope"]["holds"]  # Missing sources still constrain the owner review.

    def recheck(index, rechecked):
        current = execute(
            [
                "check",
                "--repo",
                root / "repo",
                "--package",
                "waiting_queue",
                "--image",
                args.image,
                "--state",
                rechecked,
                "--target",
                target,
                "--revision",
                revs[index],
            ],
            timeout=600,
        )
        assert current["command"] == "check"
        assert current["report"]["revision"] == revs[index]
        assert current["report"]["network"] != head(index)
        print("PASS same-revision recheck created a separate replacement head", flush=True)

    if supported and args.moves:
        rechecked = output / "rechecked"
        shutil.copytree(state, rechecked)
        recheck(7, rechecked)
        if two_cases:
            # Recheck the failure before its repair. The runner correctly
            # refuses to rewrite a revision with stored successor networks.
            prefix = output / "rechecked-failure"
            project = state / "targets" / target
            keep = set(revs[:4])
            reports = set()
            for revision in keep:
                pins = (project / "revisions" / revision / "HEAD").read_text().split()
                if len(pins) == 2:
                    reports.add(f"{pins[1]}.json")

            def later_entries(directory, names):
                path = Path(directory)
                if path == project / "revisions":
                    return set(names) - keep
                if path == project / "networks":
                    return {
                        name for name in names if read_json(path / name)["revision"] not in keep
                    }
                if path.parent == project / "reports":
                    return set(names) - reports
                return set()

            shutil.copytree(state, prefix, ignore=later_entries)
            recheck(3, prefix)
    assert digests(state) == original
    manifest = dict(
        synthetic=True,
        target=target,
        revision=revs[3],
        network=head(3),
        claim=claim,
        check=check,
        case_directory=str(case),
        case_sha256=case_pin,
        final_sha256=confirmed["final_sha256"],
        packet_sha256=receipt["packet_sha256"],
        scope_holds=confirmed["scope"]["holds"],
        disagreement_directory=str(disagreement),
        disagreement_final_sha256=held["final_sha256"],
        reviewer_identity="synthetic_caller_supplied",
        permitted_to_block=False,
        permitted_to_publish=False,
    )
    if two_cases:
        manifest["second_case"] = dict(
            claim=other_claim,
            check=other_check,
            case_sha256=second_receipt["case_sha256"],
            final_sha256=second_confirmed["final_sha256"],
            packet_sha256=second_receipt["packet_sha256"],
        )
    (output / "synthetic-review.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(
        "PASS reproduction, blind review, independent-view pins, disagreement hold and unchanged store",
        flush=True,
    )
    print(
        "Synthetic reviewer identities are caller-supplied and do not establish real independence."
    )
    print(
        "Owner authentication, attention-budget delivery, UI feedback and ambiguous renames remain separate."
    )


if __name__ == "__main__":
    main()
