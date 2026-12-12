"""Dockerfile templates: the python runner template and the Hypertrial-owned Lean image. They are constants so the package digest covers them."""

# Every FROM is digest-pinned, so the base cannot drift between builds.
_DEBIAN = (
    "debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e"
)
# The Python template uses trixie: wheels built for glibc 2.38 or newer (z3-solver 5.x) do not install on bookworm (2.36).
_DEBIAN_PYTHON = (
    "debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0"
)

PYTHON = r"""FROM __DEBIAN__ AS base
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates curl python3 tar \
 && rm -rf /var/lib/apt/lists/*
# uv 0.11.13 aarch64 release asset, digest pinned.
RUN set -eu; cd /tmp; curl --fail --silent --show-error --location --retry 3 --proto '=https' --tlsv1.2 -o uv.tar.gz https://github.com/astral-sh/uv/releases/download/0.11.13/uv-aarch64-unknown-linux-gnu.tar.gz; \
    echo "12366407dc1fdba5179b10bd69c11ebfc2eff25791366089c0b2f5701056efc5  uv.tar.gz" | sha256sum -c -; \
    tar -xzf uv.tar.gz; install -m 755 uv-aarch64-unknown-linux-gnu/uv /usr/local/bin/uv; rm -rf /tmp/uv*; uv --version
ENV UV_PYTHON_INSTALL_DIR=/opt/hypertrial/python UV_CACHE_DIR=/tmp/uv-cache
WORKDIR /src
COPY pyproject.toml uv.lock ./
RUN UV_PROJECT_ENVIRONMENT=/opt/hypertrial/link/.venv uv sync --locked --no-install-project
# UV_NO_SYNC: `uv run` uses the linked environment as built; a sync would try to build the project offline and fail.
ENV PYTHONPATH=/work/src:/work UV_OFFLINE=1 UV_NO_SYNC=1
""".replace("__DEBIAN__", _DEBIAN_PYTHON)

# The Hypertrial-owned Lean image, built by runner.image.build with template lean.
# The official release archive is the toolchain; no elan, so nothing resolves through $HOME.
LEAN_VERSION = "4.35.0"
LEAN_ARCHIVE_SHA256 = "c8f0f8a3920e839718b1343e6781fd80a3e9b1024fbcd7078eb30f54e806b028"
LEAN_TAG = f"hypertrial-lean:{LEAN_VERSION}"
LEAN = rf"""FROM {_DEBIAN} AS fetch
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates curl zstd tar \
 && rm -rf /var/lib/apt/lists/*
ARG LEAN_VERSION={LEAN_VERSION}
ARG LEAN_SHA256={LEAN_ARCHIVE_SHA256}
RUN set -eu; cd /tmp; f=lean-$LEAN_VERSION-linux_aarch64; \
    curl --fail --silent --show-error --location --retry 3 --proto '=https' --tlsv1.2 -o $f.tar.zst \
      https://github.com/leanprover/lean4/releases/download/v$LEAN_VERSION/$f.tar.zst; \
    echo "$LEAN_SHA256  $f.tar.zst" | sha256sum -c -; tar --zstd -xf $f.tar.zst; mv $f /opt/lean; \
    /opt/lean/bin/lean --version | grep -q "^Lean (version $LEAN_VERSION,"; test -x /opt/lean/bin/leanchecker
FROM {_DEBIAN}
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends git \
 && rm -rf /var/lib/apt/lists/*
COPY --from=fetch /opt/lean /opt/lean
RUN chmod -R a+rX,go-w /opt/lean
ENV PATH=/opt/lean/bin:/usr/bin:/bin HOME=/tmp LANG=C.UTF-8
USER 65534:65534
"""
