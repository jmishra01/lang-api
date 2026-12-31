# Contributing

Bug reports, fixes and documentation are welcome. For a larger change, open an issue first, so that we can agree on it
before you write it. The [roadmap](ROADMAP.md) says what is planned.

## Set up

You need Rust; `rust-toolchain.toml` picks the version. Then, in a clone of the repository:

```bash
cargo test --workspace --all-features
```

The tests run offline and need no key.

## Before you open a pull request

CI runs these, and warnings fail it:

```bash
cargo fmt --all --check
```

```bash
cargo clippy --workspace --all-targets --all-features
```

- Add a test for what you change. A bug fix needs one that fails without it.
- Add a line to `CHANGELOG.md` under "Unreleased" if users would notice the change.
- A change that breaks the public API needs a new minor version; see [VERSIONING.md](VERSIONING.md).

## Tests against the real APIs

These cost a little and need the provider's key, so they only run when asked for:

```bash
cargo test -p lang-api --test live openai -- --ignored
```

Never commit a key. If you record replies again, read them before you commit them.

## The site

The documentation pages are built from the Markdown in this repository. To see them, with Node 22.12 or newer:

```bash
cd site && npm ci && npm run build && npm run preview
```
