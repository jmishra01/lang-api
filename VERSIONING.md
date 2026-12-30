# Versioning

The crates share one version number and follow [Cargo's reading of semantic versioning](https://doc.rust-lang.org/cargo/reference/semver.html).
Before 1.0:

- A patch release, such as 0.2.0 to 0.2.1, breaks nothing. `lang-api = "0.2"` picks it up safely.
- A minor release, such as 0.2 to 0.3, may break things. The [changelog](CHANGELOG.md) lists what changed.

## What counts as breaking

- A change to the public API of `lang-api` or `lang-api-agent` that can stop code from compiling.
  This includes a new field on a public struct, or a new variant of a public enum, unless it is marked `#[non_exhaustive]`.
- Removing a cargo feature.
- Raising the minimum Rust version.
- Removing or changing a command of `lang-api`, or an endpoint or config setting of the gateway.

The gateway is a program. Its Rust library exists for that program and its tests, and can change in any release.

Providers change their own APIs at any time. Following them is a fix, unless it needs one of the changes above.

## How it is checked

CI runs [`cargo-semver-checks`](https://github.com/obi1kenobi/cargo-semver-checks) on the APIs of `lang-api` and `lang-api-agent` against the latest release on crates.io.
A pull request that breaks one on purpose raises the minor version in `Cargo.toml`, both `version` under
`[workspace.package]` and that of `lang-api` under `[workspace.dependencies]`, and says so in the changelog.

The check does not catch everything, such as a changed parameter or field type. It does not look at behaviour,
the command line or the gateway's config. Reviewing those is up to us.

To run it yourself:

```bash
cargo install cargo-semver-checks --locked
cargo semver-checks --workspace --exclude lang-api-gateway
```
