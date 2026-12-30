# Build Linux packages

Use an x86-64 Linux checkout with Rust, binutils, a C compiler, musl-gcc
(`musl-tools` on Debian) and [nFPM](https://github.com/goreleaser/nfpm/releases)
(tested with 2.49.2). From the repository root, run:

```sh
rustup target add x86_64-unknown-linux-musl
cargo test --locked --workspace --release --target x86_64-unknown-linux-musl
./packaging/build.sh
```

The script builds the two commands separately and writes a Debian, RPM and Arch
package plus `SHA256SUMS` under `target/packages/<version>/`. It publishes nothing.
Before release, install each file in a clean environment using the
[package instructions](../docs/setup.md#linux-package). Check both versions,
sync and search with a temporary home, then remove the package and verify the
archive is intact.
