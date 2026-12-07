"""Dockerfile templates for `mentat image init`. They are constants so packageDigest covers them."""

# Every FROM is digest-pinned, so the base cannot drift between builds.
_DEBIAN = "debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e"

RUST = r"""FROM __DEBIAN__ AS base
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends gcc libc6-dev make mawk python3 tar ca-certificates curl xz-utils \
 && rm -rf /var/lib/apt/lists/*
ARG RUST_VERSION=1.100.1
ARG RUST_TRIPLE=aarch64-unknown-linux-gnu
ARG RUST_SHA256=480fe52727ce7372f0b2597c24e462bb3f25d1dc534a05c3e003cf7254e69153
RUN set -eu; cd /tmp; f=rust-$RUST_VERSION-$RUST_TRIPLE; \
    curl --fail --silent --show-error --location --retry 3 --proto '=https' --tlsv1.2 -o $f.tar.xz https://static.rust-lang.org/dist/$f.tar.xz; \
    echo "$RUST_SHA256  $f.tar.xz" | sha256sum -c -; \
    tar -xJf $f.tar.xz; \
    ./$f/install.sh --prefix=/usr/local --components=rustc,cargo,rust-std-$RUST_TRIPLE,clippy-preview,rustfmt-preview; \
    rm -rf /tmp/$f /tmp/$f.tar.xz; \
    cargo --version; rustc --version; cargo clippy --version; cargo fmt --version

FROM base AS vendor
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
# Stubs let cargo resolve targets without copying source, so source edits do not change the image.
RUN mkdir -p src/bin && echo > src/lib.rs && echo 'fn main() {}' > src/bin/exchange.rs \
 && cargo vendor --locked /opt/vendor > /tmp/vendor-config.toml \
 && chmod -R a+rX,go-w /opt/vendor && cat /tmp/vendor-config.toml

FROM base
COPY --from=vendor /opt/vendor /opt/vendor
RUN mkdir -p /.cargo && printf '%s\n' \
    '[source.crates-io]' 'replace-with = "vendored-sources"' '' \
    '[source.vendored-sources]' 'directory = "/opt/vendor"' '' \
    '[net]' 'offline = true' > /.cargo/config.toml && cat /.cargo/config.toml
ENV CARGO_HOME=/tmp/cargo-home CARGO_NET_OFFLINE=true
"""

PYTHON = r"""FROM __DEBIAN__ AS base
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates curl python3 tar \
 && rm -rf /var/lib/apt/lists/*
# uv 0.11.13 aarch64 release asset, digest pinned.
RUN set -eu; cd /tmp; curl --fail --silent --show-error --location --retry 3 --proto '=https' --tlsv1.2 -o uv.tar.gz https://github.com/astral-sh/uv/releases/download/0.11.13/uv-aarch64-unknown-linux-gnu.tar.gz; \
    echo "12366407dc1fdba5179b10bd69c11ebfc2eff25791366089c0b2f5701056efc5  uv.tar.gz" | sha256sum -c -; \
    tar -xzf uv.tar.gz; install -m 755 uv-aarch64-unknown-linux-gnu/uv /usr/local/bin/uv; rm -rf /tmp/uv*; uv --version
ENV UV_PYTHON_INSTALL_DIR=/opt/mentat/python UV_CACHE_DIR=/tmp/uv-cache
WORKDIR /src
COPY pyproject.toml uv.lock ./
RUN UV_PROJECT_ENVIRONMENT=/opt/mentat/link/.venv uv sync --locked --no-install-project
ENV PYTHONPATH=/work/src:/work UV_OFFLINE=1
"""

NODE = r"""FROM node:26.10.0-bookworm-slim@sha256:3ffc19ea878019d9e9ae8971732ad4a03cda44f167107173174b60ed7c65bed3
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends python3 tar \
 && rm -rf /var/lib/apt/lists/*
# Dependencies are installed outside /opt/mentat/link, which exposes only node_modules.
WORKDIR /opt/mentat/deps
COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts && mkdir -p /opt/mentat/link && mv node_modules /opt/mentat/link/node_modules
"""

TEMPLATES = {
    "rust": RUST.replace("__DEBIAN__", _DEBIAN),
    "python": PYTHON.replace("__DEBIAN__", _DEBIAN),
    "node": NODE,
}
