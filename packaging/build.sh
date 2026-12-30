#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

target=x86_64-unknown-linux-musl
export CARGO_TARGET_DIR="$PWD/target"
# Build separately so logtrim's store/write feature stays out of yapstash.
for program in yapstash logtrim; do
    cargo build --locked --release --target "$target" -p "$program"
    binary="target/$target/release/$program"
    headers=$(readelf -l "$binary")
    if [[ "$headers" == *INTERP* ]]; then
        echo "$program requires a dynamic loader" >&2
        exit 1
    fi
done

version=$(target/$target/release/yapstash --version)
export VERSION=${version#yapstash }
logtrim_version=$(target/$target/release/logtrim --version)
if [[ "$logtrim_version" != "logtrim $VERSION" ]]; then
    echo "Version mismatch: $version and $logtrim_version" >&2
    exit 1
fi
export RELEASE=1
mkdir -p target/notices
cargo fetch --locked
cargo about generate --workspace --target "$target" --frozen --fail \
    --config packaging/about.toml packaging/notices.hbs -o target/notices/dependencies.txt
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" target/notices/rust.html

out="target/packages/$VERSION"
mkdir -p "$out"
for format in deb rpm archlinux; do
    nfpm package --config packaging/nfpm.yaml --packager "$format" --target "$out/"
done
cd "$out"
sha256sum "./yapstash_${VERSION}-${RELEASE}_amd64.deb" \
    "./yapstash-$VERSION-$RELEASE.x86_64.rpm" \
    "./yapstash-$VERSION-$RELEASE-x86_64.pkg.tar.zst" > SHA256SUMS
