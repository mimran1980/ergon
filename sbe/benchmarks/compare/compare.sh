#!/usr/bin/env bash
# Compares ergo-sbe with sbe-tool (Rust, C++, Java), zerocopy and hand-written code on real exchange messages.
#
#   compare.sh count               instructions per message (Callgrind; the same on every run). Linux, Valgrind, clang++
#   compare.sh time [CPU] [ROUNDS] nanoseconds per message on one pinned CPU, programs in alternating order. Needs a JDK too
#   compare.sh pack DIR [COMMIT]   the programs of `time`, to run on another machine: DIR/time.sh. With COMMIT, a second
#                                  program built with that commit's generator
#
# All need Java for sbe-tool's generator and the simple-binary-encoding submodule. Everything is written to generated/ and target/.
set -euo pipefail
from=$PWD
cd "$(dirname "$0")"
root=$(cd ../../.. && pwd)

generate() {
  mkdir -p generated/tool
  python3 gen_arms.py schemas
  [ -s generated/tool/java.cp ] || (
    trap 'rm -f "$init"' EXIT
    init=$(mktemp)
    cat > "$init" <<'GRADLE'
gradle.rootProject {
    afterEvaluate {
        tasks.register('generateOne', JavaExec) {
            mainClass.set('uk.co.real_logic.sbe.SbeTool')
            classpath = project(':sbe-tool').sourceSets.main.runtimeClasspath
            jvmArgs('--add-opens', 'java.base/jdk.internal.misc=ALL-UNNAMED')
            systemProperties('sbe.output.dir': project.findProperty('out'), 'sbe.xinclude.aware': 'true', 'sbe.target.language': project.findProperty('lang'))
            args = [project.findProperty('schema')]
        }
        tasks.register('printClasspath') { doLast { println('CP=' + project(':sbe-tool').sourceSets.main.runtimeClasspath.asPath) } }
    }
}
GRADLE
    here=$PWD
    cd "$root/simple-binary-encoding"
    for schema in spot fut ord fills; do
      for language in Rust Cpp Java; do
        ./gradlew -q -I "$init" generateOne "-Pschema=$here/generated/schemas/$schema.xml" "-Pout=$here/generated/tool/${language,,}" "-Plang=$language"
      done
    done
    ./gradlew -q -I "$init" printClasspath | sed -n 's/^CP=//p' > "$here/generated/tool/java.cp"
  )
  python3 gen_arms.py
}
cpp() { clang++ -std=c++17 -O3 -w -Igenerated/tool/cpp -Igenerated cpp/bench.cpp "$@"; }
build() {   # into $1: ergo, cpp, cpp-no-checks
  cargo build --release
  cp "${CARGO_TARGET_DIR:-target}/release/sbe-compare" "$1/ergo"
  cpp -o "$1/cpp"
  cpp -DSBE_NO_BOUNDS_CHECK '-DSUFFIX="cpp_no_checks"' -o "$1/cpp-no-checks"
}
pack() {
  local dir=$1 agrona old
  mkdir -p "$dir/java"
  generate
  build "$dir"
  agrona=$(tr ':' '\n' < generated/tool/java.cp | grep agrona)
  find generated/tool/java/{spot,fut,ord} -name '*.java' -print0 |
    xargs -0 javac -nowarn -cp "$agrona" -d "$dir/java" java/Bench.java generated/Fields.java
  (cd "$dir/java" && unzip -qo "$agrona" -x 'META-INF/*')
  if [ -n "${2:-}" ]; then   # this harness, over a copy of the tree with the generator of that commit
    old=$(mktemp -d)
    git -C "$root" archive "$2" | tar -C "$old" -xf -
    mkdir -p "$old/sbe/benchmarks/compare"
    cp -R Cargo.toml build.rs src generated "$old/sbe/benchmarks/compare/"
    (cd "$old/sbe/benchmarks/compare" && CARGO_TARGET_DIR=$old/target cargo build --release --features base)
    cp "$old/target/release/sbe-compare" "$dir/ergo-old"
  fi
  cp time.sh "$dir/"
  { git -C "$root" rev-parse HEAD; echo "old: ${2:-none}"; rustc -V; clang++ --version | head -1; } > "$dir/BUILD"
  # shellcheck disable=SC2094  # the list leaves itself out
  (cd "$dir" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 sha256sum > SHA256SUMS)
}
# ANCHOR: ir
ir() {   # program arm: the difference of two run lengths, so the set-up cancels
  local n t=()
  for n in 1000 3000; do
    t+=("$(ARM=$2 COUNT=$n valgrind --tool=callgrind --callgrind-out-file=/dev/null "$1" 2>&1 > /dev/null | sed -n 's/.*Collected : //p')")
  done
  printf '%s\t%d\n' "$2" $(((t[1] - t[0] + 1000) / 2000))
}
# ANCHOR_END: ir

case ${1:-} in
  count)
    generate
    mkdir -p generated/bin
    build generated/bin
    export -f ir
    for p in generated/bin/{ergo,cpp,cpp-no-checks}; do COUNT=1 "$p" | sed -n "s|^ran |$p |p"; done |
      grep -v 'clock/' | xargs -P "$(nproc)" -L1 bash -c 'ir "$0" "$1"' | sort
    ;;
  time) pack generated/kit; generated/kit/time.sh generated/times "${2:-0}" "${3:-5}" ;;
  pack)
    [ -n "${2:-}" ] || { sed -n '4,8p' compare.sh >&2; exit 2; }
    pack "$(cd "$from" && mkdir -p "$2" && cd "$2" && pwd)" "${3:-}"
    ;;
  *) sed -n '4,8p' compare.sh >&2; exit 2 ;;
esac
