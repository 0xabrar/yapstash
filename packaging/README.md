# Build Linux packages

Use an x86-64 Linux checkout with Rust, binutils, a C compiler, musl-gcc
(`musl-tools` on Debian), [cargo-about](https://github.com/EmbarkStudios/cargo-about/releases)
0.9.3 and [nFPM](https://github.com/goreleaser/nfpm/releases) 2.49.2.
From the repository root, run:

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

GitHub Actions tests every push and pull request. Pushing a tag like `v0.1.0`
that matches the workspace version runs the tests again for musl and publishes
the three packages and checksums on GitHub Releases. Each package includes
dependency and Rust library notices and the [musl copyright file](https://musl.libc.org/releases/musl-1.2.5.tar.gz).
