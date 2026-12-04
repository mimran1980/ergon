# SPDX-License-Identifier: Apache-2.0
#
# ergo-aeron without the archive control reader (so no JDK), Aeron linked in.
# Build from the repository root:
#
#   docker build -f k8s/ergo-aeron/Dockerfile -t ergo-aeron:local .

FROM rust:1.99.0-slim-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
      cmake g++ make clang libclang-dev uuid-dev libbsd-dev
ENV RUSTUP_TOOLCHAIN=1.99.0
# rusteron's build script formats the bindings it generates.
RUN rustup component add rustfmt
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p ergo-aeron-tools \
      --no-default-features --features cli,tui,static --bin ergo-aeron

# Not scratch: `kubectl cp` needs tar, the DaemonSet needs sleep.
FROM debian:trixie-slim
COPY --from=build /src/target/release/ergo-aeron /usr/local/bin/ergo-aeron
ENV LANG=C.UTF-8
# No USER: `kubectl debug node/` needs root to reach the kubelet's volumes.
# The DaemonSet sets its own non-root uid.
CMD ["sleep", "infinity"]
