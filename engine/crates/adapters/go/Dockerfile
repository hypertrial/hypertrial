FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS fetch
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
RUN curl --fail --silent --show-error --location --retry 3 --proto '=https' --tlsv1.2 -o /tmp/go.tgz https://go.dev/dl/go1.27.4.linux-arm64.tar.gz \
    && echo "3392582988a273a87ab5043ee1b2c9c17a2c3c00580bf9326c47a2e0aaaeac92  /tmp/go.tgz" | sha256sum -c - \
    && tar -C /opt -xzf /tmp/go.tgz \
    && /opt/go/bin/go version | grep -F 'go1.27.4 linux/arm64'
FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
COPY --from=fetch /opt/go /opt/go
ENV PATH=/opt/go/bin:/usr/bin:/bin GOWORK=off GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local CGO_ENABLED=0 GOENV=off GOCACHE=/scratch/build GOMODCACHE=/scratch/mod GOPATH=/scratch/go
USER 65534:65534
