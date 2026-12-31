# Contributing to kvmkit

`kvmkit` is early and single-maintainer, so please keep that in mind when waiting on a review.

## Before you start

- **Bugs and small fixes:** open an issue or pull request directly.
- **Anything larger:** open an issue first and describe what you want to change. Hardware boot contracts, storage layouts, and wire surfaces are tight by design, and a short alignment saves wasted work.

## Making a change

See [`AGENTS.md`](AGENTS.md) for the repository rules and review requirements.

1. Develop on a topic branch and open a pull request targeting `main`.
2. Include tests that fail without the change. Never claim live-hardware behavior from mocks or VMs alone.
3. Write commit subjects as `type(scope): what changed`.
4. Keep partial work on its branch until it works end to end rather than landing half-built code onto `main`.

## Running checks

Run the relevant [CI checks](.github/workflows/ci.yml) from the repository root. Use `bash scripts/check-public-ready.sh` to scan tracked files for common private data and licence patterns.

### Rust workspace

Use stable Rust with `rustfmt` and `clippy`. The workspace declares its minimum Rust version in [`Cargo.toml`](Cargo.toml). The default features require no board SDK.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Run `cargo deny check licenses bans sources` with the `cargo-deny` version pinned in [`.mise.toml`](.mise.toml).

### Web console

Use the Node.js and pnpm versions pinned in [`.mise.toml`](.mise.toml).

```sh
pnpm --dir web install --frozen-lockfile
pnpm --dir web check
pnpm --dir web test
pnpm --dir web build
```

### End-to-end tests

Run the web build above before building `kvmkitd` so it embeds the current console. Playwright starts the daemon in mock mode and uses Chromium and WebKit.

```sh
pnpm --dir web exec playwright install chromium webkit
cargo build --bin kvmkitd
pnpm --dir web test:e2e
```

On Linux, add `--with-deps` after `playwright install` if the browser system dependencies are missing.

### Nix

With flakes enabled, run `nix flake show --all-systems` to evaluate the flake outputs.

## Using AI

`kvmkit` is developed with coding agents, and agent-assisted contributions are welcome. End the pull request description with one closing line naming the authoring model(s) and harness(es)—for example, `Written with Gemini 4 Neon (Antigravity).` Do not add `Co-Authored-By:` trailers for AI models or agents to commits or squash merges; reserve `Co-Authored-By:` for human co-authors. What matters is that you can explain what the change does, that you ran it, and how you verified it.

## Rules

- **Invented test data only.** Never commit real hostnames, private LAN or tailnet IPs, MAC addresses, rack port names, credentials, or local machine paths.
- **Clean-room licensing.** Keep `daemon/`, `web/`, `os/`, `docs/`, and `scripts/` MIT-only. Never copy or port code from GPL-only userspace projects or non-OSI/source-available projects. See the [licence boundaries](docs/internals/licensing.md) for kernel patches and device trees.

## Licence

`kvmkit` is MIT-licensed by default; see [`LICENSE`](LICENSE) and [`docs/internals/licensing.md`](docs/internals/licensing.md). By contributing, you agree that your contribution is under the licence governing the path you modify.
