# ── Aeron / Java / cluster harness recipes ────────────────────────────────

# Check the cluster crate (lib: fmt + clippy + tests, no Java required).
check-aeron-cluster:
    cd cluster && cargo fmt --check
    cd cluster && cargo clippy --all-targets -- -D warnings
    cd cluster && cargo test --lib

# Cluster integration tests (requires a JDK 17 or newer, 25 recommended, and
# Aeron release jars — the harness build script fetches them; slow). The
# harness runs $JAVA_HOME/bin/java, else java on PATH.
# Cluster integration tests (Java 25 and the Aeron release jars; slow)
test-aeron-cluster-harness:
    cargo test -p ergo-aeron-cluster-test-harness -- --test-threads=1

# Maven Central's jars of the release .upstream-pins names, sha256-checked,
# into target/aeron-jars/<version>/. A no-op, offline included, once fetched.
# Fetch the pinned Aeron release jars
fetch-aeron-jars:
    ./scripts/fetch-aeron-jars.sh
