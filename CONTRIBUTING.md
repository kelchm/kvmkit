# Contributing to kvmkit

`kvmkit` is early and single-maintainer, so please keep that in mind when waiting on a review.

## Before you start

- **Bugs and small fixes:** open an issue or pull request directly.
- **Anything larger:** open an issue first and describe what you want to change. Hardware boot contracts, storage layouts, and wire surfaces are tight by design, and a short alignment saves wasted work.

## Making a change

[`AGENTS.md`](AGENTS.md) holds the repository commands and rules. In short:

1. Develop on a topic branch and open a pull request targeting `main`.
2. Include tests that fail without the change. Never claim live-hardware behavior from mocks or VMs alone.
3. Write commit subjects as `type(scope): what changed`.
4. Keep partial work on its branch until it works end to end rather than landing half-built code onto `main`.

## Using AI

`kvmkit` is developed with coding agents, and agent-assisted contributions are welcome. End the pull request description with one closing line naming the authoring model(s) and harness(es)—for example, `Written with Gemini 4 Neon (Antigravity).` Do not add `Co-Authored-By:` trailers for AI models or agents to commits or squash merges; reserve `Co-Authored-By:` for human co-authors. What matters is that you can explain what the change does, that you ran it, and how you verified it.

## Rules

- **Invented test data only.** Never commit real hostnames, private LAN or tailnet IPs, MAC addresses, rack port names, credentials, or local machine paths.
- **Clean-room licensing.** Keep `daemon/`, `web/`, and `os/` strictly MIT-compatible. Never copy or port code from GPL-only userspace projects or non-OSI/source-available projects. Linux kernel patches belong only under `platforms/*/patches/**` (`GPL-2.0-only`), and Linux device trees belong only under `boards/*/dts/**` (`GPL-2.0-or-later OR MIT`).

## Licence

`kvmkit` is MIT-licensed by default; see [`LICENSE`](LICENSE) and [`LICENSES/README.md`](LICENSES/README.md). By contributing, you agree that your contribution is under the licence governing the path you modify.
