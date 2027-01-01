# Contributing to kvmkit

`kvmkit` is early and single-maintainer, so please keep that in mind when waiting on a review.

## Before you start

- **Bugs and small fixes:** open an issue or pull request directly.
- **New hardware targets:** contributions adding other 64-bit IP-KVM boards or SBCs are welcome. Open an issue first to align on the boot contract, storage layout, and recovery path, then follow [Add a board](#add-a-board).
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

### Add a board

1. Pick a [stable board ID and layout](docs/design/board-releases.md#identities). Document the hardware revisions, storage map, boot selection and recovery procedure. Keep shared silicon support in `platforms/`, board-specific code in `boards/<id>/` and installation settings in a downstream flake.
2. Add the board module, image builder and an operator template to [the registry](boards/registry.nix). The builder receives packages for its declared system. Use `rootfsSlotMiB` only for [two equal slots in one partition](docs/internals/os-and-updates.md#root-filesystem-slot-size). Leave `staging` unset until the board has its own verification check.
3. Test selection, identity and package names in [the registry check](os/tests/board-registry.nix). Keep simulated targets in tests. Record physical evidence and limits in the README and the board guide.
4. To opt into staging, list the installation files and their roles. Set `verificationCheck` to the local name of a check in the board entry, such as `fit-verify`. The check must verify the install set against the update and return a JSON file with the image identity in `identityField`. See the [GL-RM1PE check](boards/gl-rm1pe/verify.nix).

### Rehearse a board release

Run `nix eval --json .#lib.boards` from a clean checkout. A board with a `stagingCheck` has a local rehearsal on its declared build system. For the GL-RM1PE, use an ARM64 Linux builder with user namespaces for the file-backed update test.

```sh
nix build .#checks.aarch64-linux.gl-rm1pe-release-staging
cat result/gl-rm1pe/manifest.json
(cd result/gl-rm1pe && sha256sum -c SHA256SUMS)
```

On macOS use `shasum -a 256 -c SHA256SUMS` in the same directory. The [staging output](docs/internals/os-and-updates.md#release-staging) is unsigned and lacks an operator key. Do not install or distribute it. To make an image for your own board, [build a site image](docs/guide/how-to/build-gl-rm1pe.md).

## Using AI

`kvmkit` is developed with coding agents, and agent-assisted contributions are welcome. End the pull request description with one closing line naming the authoring model(s) and harness(es)—for example, `Written with Gemini 4 Neon (Antigravity).` Do not add `Co-Authored-By:` trailers for AI models or agents to commits or squash merges; reserve `Co-Authored-By:` for human co-authors. What matters is that you can explain what the change does, that you ran it, and how you verified it.

## Rules

- **Invented test data only.** Never commit real hostnames, private LAN or tailnet IPs, MAC addresses, rack port names, credentials, or local machine paths.
- **Clean-room licensing.** Keep `daemon/`, `web/`, `os/`, `docs/`, and `scripts/` MIT-only. Never copy or port code from GPL-only userspace projects or non-OSI/source-available projects. See the [licence boundaries](docs/internals/licensing.md) for kernel patches and device trees.

## Licence

`kvmkit` is MIT-licensed by default; see [`LICENSE`](LICENSE) and [`docs/internals/licensing.md`](docs/internals/licensing.md). By contributing, you agree that your contribution is under the licence governing the path you modify.
