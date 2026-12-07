#!/usr/bin/env bash
# Builds the release archives of ergo-aeron and sbe-inspect for this platform
# into dist/ (on Linux a .deb and an .rpm of each too), with the default
# features and `http`, so `--schema https://...` works. TLS is the platform's:
# OpenSSL 3 on Linux, loaded at run time.
# Linux runs it inside a manylinux_2_28 image (glibc 2.28), as
# .github/workflows/binaries.yml does; macOS runs it on the host (JDK 17+).
set -euo pipefail
cd "$(dirname "$0")/.."

os=$(uname -s)
arch=$(uname -m)
# Aeron's C is otherwise compiled for the build machine's CPU (-march=native).
case "$os-$arch" in
    Linux-x86_64) triple=x86_64-unknown-linux-gnu march=x86-64 ;;
    Linux-aarch64) triple=aarch64-unknown-linux-gnu march=armv8-a ;;
    Darwin-arm64) triple=aarch64-apple-darwin march=armv8.4-a; export MACOSX_DEPLOYMENT_TARGET=11.0 ;;
    *) echo "unsupported platform: $os-$arch" >&2; exit 1 ;;
esac
export RUSTERON_C_MARCH=$march
# Older macOS has no sha256sum.
if [ "$os" = Darwin ]; then sha256sum() { shasum -a 256 "$@"; }; fi

if [ "$os" = Linux ]; then
    # libclang for bindgen, a JDK for the archive codecs, EPEL's libbsd, dpkg
    # and OpenSSL 3 (the base's own is 1.1, which current distributions lack).
    dnf install -y -q clang dpkg java-17-openjdk-devel libatomic libbsd-devel libuuid-devel \
        openssl3-devel rpm-build
    export OPENSSL_INCLUDE_DIR=/usr/include/openssl3 OPENSSL_LIB_DIR=/usr/lib64/openssl3
    export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
    # rusteron's build replaces CMAKE_C_FLAGS, which drops -fPIC, and this gcc
    # (unlike Debian's) does not default to it: the link fails without this.
    CMAKE_TOOLCHAIN_FILE=$(mktemp)
    echo 'set(CMAKE_POSITION_INDEPENDENT_CODE ON)' >"$CMAKE_TOOLCHAIN_FILE"
    export CMAKE_TOOLCHAIN_FILE
    if ! command -v rustup >/dev/null; then
        # A pinned rustup-init, checked against the hash pinned here (from
        # static.rust-lang.org's rustup-init.sha256 for this version). The
        # toolchain itself comes from rust-toolchain.toml. Bump the version and
        # both hashes together.
        rustup_version=1.29.3
        case "$arch" in
            x86_64) rustup_sha256=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55 ;;
            aarch64) rustup_sha256=9f608c142e0e38a78957d0661ba1dfaf0b6fb37184cfaa4b9a0aa57af6184282 ;;
        esac
        rustup_init=$(mktemp)
        curl --proto '=https' --tlsv1.2 -sSfo "$rustup_init" \
            "https://static.rust-lang.org/rustup/archive/$rustup_version/$triple/rustup-init"
        echo "$rustup_sha256  $rustup_init" | sha256sum -c -
        chmod +x "$rustup_init"
        "$rustup_init" -y --profile minimal --default-toolchain none
        rm -f "$rustup_init"
    fi
fi

# package <tool> <binary> <deb dependencies>: dist/<tool>-<triple>.{deb,rpm}.
# rpmbuild reads the .rpm's library requirements from the binary itself.
package() {
    local tool=$1 bin=$2 depends=$3 work desc debarch
    case "$tool" in
        ergo-aeron) desc="Inspect an Aeron media driver's counters, streams, errors and loss" ;;
        sbe-inspect) desc="Decode SBE messages at run time, as a pipe filter" ;;
    esac
    case "$arch" in x86_64) debarch=amd64 ;; aarch64) debarch=arm64 ;; esac
    work=$(mktemp -d)

    install -Dm755 "$bin" "$work/deb/usr/bin/$tool"
    install -Dm644 LICENSE "$work/deb/usr/share/doc/$tool/copyright"
    mkdir "$work/deb/DEBIAN"
    cat >"$work/deb/DEBIAN/control" <<EOF
Package: $tool
Version: $version
Architecture: $debarch
Maintainer: Mohammed Imran
Section: utils
Priority: optional
Homepage: https://github.com/mimran1980/ergon
Depends: $depends
Description: $desc
EOF
    chmod 755 "$work/deb"
    dpkg-deb --root-owner-group -Zxz --build "$work/deb" "dist/$tool-$triple.deb"

    cat >"$work/$tool.spec" <<EOF
Name: $tool
Version: $version
Release: 1
Summary: $desc
License: Apache-2.0
URL: https://github.com/mimran1980/ergon
Requires: ca-certificates
%description
$desc.
%install
install -Dm755 $(realpath "$bin") %{buildroot}/usr/bin/$tool
install -Dm644 $PWD/LICENSE %{buildroot}/usr/share/licenses/$tool/LICENSE
%files
/usr/bin/$tool
%license /usr/share/licenses/$tool/LICENSE
EOF
    rpmbuild -bb --quiet --define "_topdir $work/rpm" --define "debug_package %{nil}" \
        --define "__os_install_post %{nil}" --define "_build_id_links none" "$work/$tool.spec"
    cp "$work"/rpm/RPMS/*/*.rpm "dist/$tool-$triple.rpm"
}

target=${CARGO_TARGET_DIR:-target}
# Plain `http`, for both packages: ergo-aeron-tools dev-depends on itself, so
# `ergo-aeron-tools/http` would name that dependency and be ignored.
cargo build --locked --release -p ergo-aeron-tools -p ergo-sbe-inspect --bin ergo-aeron --bin sbe-inspect \
    --features http
version=$(cargo pkgid -p ergo-sbe-inspect | sed 's/.*[#@]//')
mkdir -p dist
for tool in ergo-aeron sbe-inspect; do
    bin=$target/release/$tool
    "$bin" --help >/dev/null

    # Each must try to fetch a schema URL (nothing listens on port 1).
    url=https://127.0.0.1:1/schema.xml
    case "$tool" in
        ergo-aeron) said=$("$bin" messages --stream 1 --schema "$url" 2>&1 || true) ;;
        sbe-inspect) said=$("$bin" "$url" </dev/null 2>&1 || true) ;;
    esac
    if [[ $said != *"$url"* || $said == *"without the"* ]]; then
        echo "$tool: schema URLs do not work in this build: $said" >&2
        exit 1
    fi

    # Fail if a binary needs a library the packages and install docs do not name.
    if [ "$os" = Linux ]; then
        needed=$(readelf -d "$bin" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p')
        glibc=$(readelf -V "$bin" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -n 1)
        echo "$tool needs: ${needed//$'\n'/ } (newest symbol version $glibc)"
        [ -n "$needed" ] || { echo "$tool: no shared libraries listed" >&2; exit 1; }
        depends="libc6 (>= ${glibc#GLIBC_})"
        for lib in $needed; do
            case "$lib" in
                libc.so.6 | libm.so.6 | libdl.so.2 | librt.so.1 | libpthread.so.0 | ld-linux*) ;;
                libgcc_s.so.1) depends+=", libgcc-s1 | libgcc1" ;;
                libatomic.so.1) depends+=", libatomic1" ;;
                libbsd.so.0) depends+=", libbsd0" ;;
                libuuid.so.1) depends+=", libuuid1" ;;
                # libssl3 holds both; the roots HTTPS schemas are checked against.
                libssl.so.3) depends+=", libssl3, ca-certificates" ;;
                libcrypto.so.3) ;;
                *) echo "$tool: unexpected shared library: $lib" >&2; exit 1 ;;
            esac
        done
    else
        needed=$(otool -L "$bin" | tail -n +2 | awk '{print $1}')
        echo "$tool needs: ${needed//$'\n'/ }"
        extra=$(grep -vE '^(/usr/lib/|/System/)' <<<"$needed" || true)
        if [ -z "$needed" ] || [ -n "$extra" ]; then
            echo "$tool: unexpected shared libraries: ${extra:-none listed}" >&2
            exit 1
        fi
    fi

    # Named by target triple: cargo-binstall and the Homebrew formulae rely on it.
    tar -czf "dist/$tool-$triple.tar.gz" -C "$target/release" "$tool" -C "$PWD" LICENSE
    if [ "$os" = Linux ]; then
        package "$tool" "$bin" "$depends"
    fi
done
(
    cd dist
    for file in *.tar.gz *.deb *.rpm; do
        # macOS has no packages, so those globs stay unmatched there.
        [ -e "$file" ] || continue
        sha256sum "$file" >"$file.sha256"
    done
)
ls -l dist
