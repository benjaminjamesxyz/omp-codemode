# Contributing to omp-codemode

Thanks for helping out.

## Development

```sh
git clone https://github.com/benjaminjamesxyz/omp-codemode
cd omp-codemode
cargo build
cargo test
```

Requirements: Rust 1.89 or newer (MSRV). No cmake or C toolchain is needed — TLS uses rustls with the `ring` provider.

Before opening a pull request:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

CI runs the same checks on Linux and macOS, plus a build against the MSRV toolchain and `cargo publish --dry-run`.

## Pull requests

- Keep the change focused; one topic per pull request.
- Add tests for behaviour changes. The suite must stay green without network access.
- Update `README.md` when you change a helper, a limit, or the discovery order, and add a line to `CHANGELOG.md`.
- Do not bump the version in `Cargo.toml`; releases are cut by the maintainer.

## Reporting bugs

Open an issue with the output of `omp-codemode --version`, the omp version, and the smallest reproduction you have. For a security issue, follow [SECURITY.md](SECURITY.md) instead.

## License

`omp-codemode` is licensed under the GNU General Public License version 2 only (see [LICENSE](LICENSE)). By contributing, you agree that your contribution is licensed under the same terms.
