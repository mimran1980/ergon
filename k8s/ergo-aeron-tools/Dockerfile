# SPDX-License-Identifier: Apache-2.0
#
# ergo-aeron-tools without the archive control reader, Aeron linked in.
# Build from the repository root:
#
#   docker build -f k8s/ergo-aeron-tools/Dockerfile -t ergo-aeron-tools:local .

# The Debian base of the runtime image, by tag and digest so it does not change
# under a release. Bump both together (the digest is the tag's multi-platform
# index). Declared before the first FROM so later FROM lines can use it.
ARG DEBIAN=debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0

FROM rust:1.99.0-slim-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
      cmake g++ make
ENV RUSTUP_TOOLCHAIN=1.99.0
# Aeron's C is compiled here, not taken from ergo-aeron's prebuilt libraries.
ENV ERGO_AERON_SYS_FROM_SOURCE=1
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p ergo-aeron-tools \
      --no-default-features --features cli,tui --bin ergo-aeron-tools

# Not scratch: `kubectl cp` needs tar, the DaemonSet needs sleep.
FROM ${DEBIAN} AS runtime
ENV LANG=C.UTF-8
# What the ready-built binaries load: OpenSSL 3, the root certificates for
# HTTPS schema URLs and, on arm64, libatomic. Installed on the target platform
# (QEMU builds the other one in the release workflow).
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates libatomic1 libssl3t64 \
 && rm -rf /var/lib/apt/lists/*
COPY LICENSE /usr/share/licenses/ergo-aeron-tools/LICENSE
# No USER: `kubectl debug node/` needs root to reach the kubelet's volumes.
# The DaemonSet sets its own non-root uid.
CMD ["sleep", "infinity"]

# The release workflow's image (`--target release`): the release's ready-built
# binaries instead of the build above. The context is a directory holding
# LICENSE and amd64/ and arm64/ with the binaries.
FROM runtime AS release
ARG TARGETARCH
COPY ${TARGETARCH}/ergo-aeron-tools ${TARGETARCH}/sbe-inspect /usr/local/bin/

# The default target.
FROM runtime
COPY --from=build /src/target/release/ergo-aeron-tools /usr/local/bin/ergo-aeron-tools
