# Contributing

1. Open an issue before a large change.
2. Work on a branch and open a pull request. `main` takes changes no other way.
3. Do not report security flaws in a public issue: see [SECURITY.md](SECURITY.md).

Code, identifiers, comments and commit messages are in English. [README-ptbr.md](README-ptbr.md) carries the content of
[README.md](README.md) in Portuguese, so a change to one goes to the other.

## Environment

`rustup` reads `rust-toolchain.toml` and installs the compiler, clippy, rustfmt and the wasm target. The README covers
the rest: [running it](README.md#running-it) and [the checks](README.md#development).

## Before sending

CI runs the commands in [Development](README.md#development), only for the parts the pull request touches, and the merge
waits for the check named `ci passed`. It also runs cargo-deny, which does not block the merge:

```bash
cargo deny check advisories licenses sources
```

A new dependency comes with its `Cargo.lock` change and with its license allowed in `deny.toml`.

## Code rules

- Warnings are errors. `unwrap`, `expect`, `panic!`, indexing and unchecked arithmetic are denied outside tests.
- No `#[allow]` in the code. A lint that does not fit is discussed and turned off in `Cargo.toml`, with the reason.
- Write a comment only when deleting it would make someone bring a bug back.

## Commits and pull requests

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/), with lines of up to 100
characters. In the pull request, say what changed, why, and how you checked it.
