"""A revision argument that git could read as an option is refused before git sees it."""

import subprocess

import pytest

from hypertrial import image


def test_a_revision_that_starts_with_a_dash_is_refused(tmp_path):
    subprocess.run(["git", "init", "-q", str(tmp_path)], check=True)

    with pytest.raises(ValueError, match="Invalid revision"):
        image.resolve_revision(tmp_path, "--output=/tmp/hypertrial-probe")
