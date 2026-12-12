import io
import json
import subprocess
import sys

from typer.testing import CliRunner

from hypertrial.bridge import serve
from hypertrial.cli import app


def test_version_is_eager_and_does_not_create_state(tmp_path):
    state = tmp_path / "state"
    for args in (["--version"], ["--state", str(state), "--version"]):
        result = CliRunner().invoke(app, args)
        assert result.exit_code == 0
        assert result.stdout == "hypertrial 1.0.0.dev0\n"
        assert not state.exists()


def test_version_json_is_the_pairing_identity_the_bridge_reports(tmp_path):
    result = CliRunner().invoke(app, ["--version", "--json"])
    assert result.exit_code == 0, result.output
    identity = json.loads(result.stdout)
    assert set(identity) == {"packageDigest", "version"}
    assert identity["version"] == "1.0.0.dev0"
    out = io.BytesIO()
    serve(
        tmp_path / "state",
        io.BytesIO(b'{"id":1,"method":"initialize","params":{"protocol":3}}\n'),
        out,
    )
    assert json.loads(out.getvalue())["result"]["core"] == identity
    fresh = subprocess.run(
        [
            sys.executable,
            "-P",
            "-c",
            "from hypertrial.cli import app; app()",
            "--version",
            "--json",
        ],
        capture_output=True,
        check=True,
    ).stdout
    assert json.loads(fresh) == identity
