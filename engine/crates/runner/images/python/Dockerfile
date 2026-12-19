# Minimal Python 3.14 image for running checks against a target snapshot in the v2 Docker runner.
#
# Python 3.14 is the version waiting-queue declares in its .python-version, pinned here to a patch release. uv installs
# it from python-build-standalone, and uv verifies the download against its own checksums. The base image is pinned by
# digest: it is the Debian slim digest that v1 pins in src/hypertrial/image_templates.py. The uv release is pinned by
# SHA-256 to the release v1 uses. The apt packages are pinned to the versions the first build installed, as v1 pins
# its image packages.
#
# See ../../README.md for the build command and for what a build downloads.
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0

RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      ca-certificates=20250419+deb13u1 curl=8.14.1-2+deb13u7 \
 && rm -rf /var/lib/apt/lists/*

# uv 0.11.13, the aarch64 Linux release asset, checked against its SHA-256.
RUN set -eu; cd /tmp; \
    curl --fail --silent --show-error --location --retry 3 --proto '=https' --tlsv1.2 -o uv.tar.gz \
      https://github.com/astral-sh/uv/releases/download/0.11.13/uv-aarch64-unknown-linux-gnu.tar.gz; \
    echo "12366407dc1fdba5179b10bd69c11ebfc2eff25791366089c0b2f5701056efc5  uv.tar.gz" | sha256sum -c -; \
    tar -xzf uv.tar.gz; install -m 755 uv-aarch64-unknown-linux-gnu/uv /usr/local/bin/uv; rm -rf /tmp/uv*

# The interpreter lives under /opt, which the image never changes after the build. `--default` links python and
# python3 into the bin directory on PATH. The check fails the build if the version is not 3.14.5.
ENV UV_PYTHON_INSTALL_DIR=/opt/python UV_PYTHON_BIN_DIR=/usr/local/bin UV_PYTHON_CACHE_DIR=/tmp/uv-cache
RUN uv python install 3.14.5 --default \
 && python3 -c 'import sys; assert sys.version_info[:3] == (3, 14, 5), sys.version' \
 && rm -rf /tmp/uv-cache

USER 65534:65534
