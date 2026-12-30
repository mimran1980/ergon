# SPDX-License-Identifier: Apache-2.0
#
# The lab's probe image: gapprobe, stress-ng (the helper load) and procps
# (ps -L for the placement check). Built where the probe runs, loaded into
# kind, never pushed: docker build -t ergon-gapprobe:lab <this directory>.
FROM rust:1.99.0-trixie AS build
WORKDIR /src
COPY Cargo.toml ./
COPY src src
# no dependencies: nothing to lock or fetch. One test at a time: the page-fault
# test failed in 69 of 300 parallel runs of the suite and in none of 300 serial
RUN cargo build --release && cargo test --release -- --test-threads=1

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends stress-ng procps \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/gapprobe /usr/local/bin/gapprobe
