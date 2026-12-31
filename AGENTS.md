# Working on kvmkit

`kvmkit` is an immutable, `dm-verity`-verified A/B IP-KVM operating system, Rust KVM daemon (`kvmkitd` + `kvmkitctl`), and Svelte 5 web console. [`README.md`](README.md) says where the project stands and what lives in each folder, and [`ARCHITECTURE.md`](ARCHITECTURE.md) maps the boundaries, core guarantees, and settled technical decisions.

## Skills

Read the matching skill under `.agents/skills/` before starting work in its area:

- [`.agents/skills/kvmkit-review/SKILL.md`](.agents/skills/kvmkit-review/SKILL.md) — adversarial review standard, core guarantees, usage/threat model, finding dispositions, and hard stop triggers.
- [`.agents/skills/kvmkit-hardware/SKILL.md`](.agents/skills/kvmkit-hardware/SKILL.md) — board boot contracts, FIT packaging, `misc` BCB ordering, kernel/driver hazards, live-hardware safety, and verification taxonomy.
- [`.agents/skills/kvmkit-docs/SKILL.md`](.agents/skills/kvmkit-docs/SKILL.md) — documentation structure, shipped-truth discipline, code-to-doc citations, voice, and public-ready scrub rules.
- [`.agents/skills/kvmkit-issues/SKILL.md`](.agents/skills/kvmkit-issues/SKILL.md) — native GitHub Issue Types, epic-as-map rules, promotion threshold, and anti-noise rules.

## Public-ready and clean-room boundary

Treat this repository as public-ready even while it is private on GitHub.

- **No private environment data:** Never commit real homelab hostnames, private LAN or tailnet IPs, MAC addresses, real rack/port labels, credentials, personal machine names, local user paths (`/Users/...`, `/home/...`), or private operational notes into code, comments, fixtures, docs, commits, issues, or PRs. All test fixtures and UI port names are invented.
- **Clean-room MIT boundary:** `daemon/`, `web/`, `os/`, `docs/`, and `scripts/` are strictly MIT-licensed and written clean-room. Never copy or port code from GPL-only KVM userspace projects (`skvmd`, PiKVM) or non-OSI/source-available projects (`Rackside-RM10`, PolyForm Shield). Linux kernel patches live only under `platforms/*/patches/**` (`GPL-2.0-only`), and Linux device trees live only under `boards/*/dts/**` (`GPL-2.0-or-later OR MIT`), tracked in [`REUSE.toml`](REUSE.toml) and [`docs/internals/licensing.md`](docs/internals/licensing.md).

## Hardware and boot safety

- **Never touch live hardware unasked:** Do not SSH into, reboot, or flash a physical KVM board without explicit per-operation user approval.
- **Follow the boot contract:** Read [`.agents/skills/kvmkit-hardware/SKILL.md`](.agents/skills/kvmkit-hardware/SKILL.md) before changing anything under `platforms/`, `boards/`, `os/initramfs/`, `os/updater/`, `os/verity/`, or flashing/FIT scripts. Never write to a board's primary `boot` slot without first setting the persistent `misc` BCB (`boot-recovery` at offset 16 KiB) and confirming a working `recovery` slot.
- **Never boot unpatched `lt6911c` under vendor userspace:** Stock GL.iNet userspace (`S23hdmi`) flashes the HDMI bridge SPI firmware if the `version` sysfs attribute is missing.
- **Label verification honestly:** Distinguish static/build checks, VM/QEMU runs, and real-hardware tests explicitly. Hardware, kernel, USB gadget, and boot-path fixes are never proven on mocks alone without real-device verification or an explicit unverified callout.

## Reviews and landing by reversibility

Land nothing a revert cannot undo until it is complete and proven. Known-incomplete work stays on its branch; never land transitional stopgaps onto `main` when the real fix requires a layout, contract, or boot-format change.

- **Tier 1 (mistakes outlive a revert — paths in [`.github/review-tiers.toml`](.github/review-tiers.toml)):** Bootloader/FIT packaging, initramfs, `dm-verity`, A/B slot switching and updater, kernel configs/patches/DTS, flashing/install scripts, USB HID/gadget/media/switch control, auth/TLS, licensing boundaries, and CI/guardrail workflows.
  - Requires **two independent adversarial cross-vendor reviews** from two different model vendors before marking ready.
  - On two-vendor PRs, the taste ≥ 7 reviewer runs a delete-only pass first.
  - Any change altering partition layout, FIT format, update trust chain, or flashing procedures requires explicit owner approval before merge and before any live-device run.
- **Tier 2 (reversible by revert — ordinary code, UI, tests, docs):**
  - Requires **one adversarial cross-vendor review** from a vendor distinct from the author (and rated ≥ 7 for taste when authored by a model rated < 7 for taste) before marking ready.
- **Security design gate:** Once a security architecture (authentication, session transport, signed update verification, trust boundaries) is written down and before it is implemented, run at least **four independent reviews**.
- **Review process:** Reviews run read-only against the actual diff and code, not the author's summary, following [`.agents/skills/kvmkit-review/SKILL.md`](.agents/skills/kvmkit-review/SKILL.md). Before implementing a bug or reliability fix, state the observed failure, smallest reproducer, invariants to preserve, what it deletes, and what would invalidate the approach. Every review finding receives one of five explicit dispositions (`Fix`, `File`, `Accept`, `Escalate`, or `Reject` with a concrete reason); silently dropping a finding never counts. After fix commits, run delta-only re-review via `git range-diff` (batching fixes into one push per round).
- **Hard stop triggers:** Pause and regroup with the owner before writing more code if (1) a PR hits a third round of fixes for blocking findings, (2) fixing a finding requires a second structural workaround or unapproved persistent/wire/boot format change, or (3) scope grows beyond the agreed slice.
- **No open questions in PR descriptions:** Keep PR bodies strictly factual (what changed, how verified, dispositioned review findings). Put open decisions in chat or a GitHub issue.

## AI attribution

Never add `Co-Authored-By:` trailers for AI models or agents to commits or squash merges (overriding global commit-trailer defaults; reserve `Co-Authored-By:` for human co-authors). Instead, end the pull request description with one closing line naming the authoring model(s) and harness(es)—for example, `Written with Gemini 4 Neon (Antigravity).` or `Written with Gemini 4 Neon (Antigravity) and Claude Opus 5.6 (Claude Code).` (optionally `, reviewed by GPT-6.3 Astra (Codex).` when not noted above). When another model updates the PR, rewrite that line concisely instead of appending clauses; deduplicate models, omit revision history, and name any shared host or tool (such as T3 Code) at most once.

## Stack rules

### Rust daemon (`daemon/`)

- Keep board and SoC specifics behind explicit traits (`CaptureSource`, `VideoEncoder`, `AudioSource`, `HidSink`, `SwitchController`).
- Keep Rockchip MPP FFI bindings behind `--features rkmpp` so `cargo test` and default builds succeed on macOS and x86_64/ARM64 Linux without vendor SDKs.
- Use plain `cargo` (never override `CARGO_TARGET_DIR` to scratch paths) and enforce `cargo clippy --workspace --all-targets -- -D warnings`.
- Write to `/dev/hidgN` via raw `O_NONBLOCK` syscalls (`open`/`write`/`poll`) with bounded per-report and cumulative deadlines rather than async epoll wrappers over `f_hid`.
- Keep the USB gadget pure HID (`00/00/00`) by default; link strictly read-only `mass_storage` only on explicit attach and warn on USB re-enumeration.
- Keep `kvmkitctl` strictly on the same serialized HID/switch coordinator as `kvmkitd` via local IPC; never write directly to `/dev/hidgN` from a second process while `kvmkitd` holds it.

### Web console (`web/`)

- Use Svelte 5 (`runes: true`, `svelte-check` failing on warnings), strict TypeScript, Vite, and `pnpm` (never `npm`).
- Keep WebCodecs worker, WebRTC signaling, HID capture, and API transport in framework-free `src/lib/*.ts` modules.
- Use plain scoped CSS with CSS custom properties (light/dark tokens) and native browser controls; avoid heavy UI kits or Tailwind.
- Enforce strict CSP: no `{@html}`, no inline scripts, no external CDNs, self-hosted assets only.
- **UI craft:** Agree on the spatial model before drawing new screens; inspect seams, borders, and alignment first; write copy as labels and numbers rather than narration ("On device", not "On it"; no reassuring prose); preserve working elements when revising criticised ones; keep zero layout shift during state changes (such as switching inputs or toggling alerts); verify desktop (`1440×900`), compact (`728×560`), and phone (`390×844`) viewports with realistic long host names.

### Immutable OS (`os/`, `platforms/`, `boards/`)

- Target NixOS `image-based-appliance` + `perlless`, EROFS Zstd (`--hard-dereference`), `dm-verity`, and `rugix-ctrl` in userspace-only mode.
- Keep user features (`vpn-tailscale`, `vpn-netbird`, `vpn-wireguard`, `acme`, `metrics`) as composable NixOS modules without arbitrary runtime boot hooks in `/persist`.
- When adding the first dependency manifests (`Cargo.toml`, `package.json`, `flake.lock`), Dockerfiles, or GitHub Actions workflows, add `.github/renovate.json5`, `deny.toml`, and a scheduled vulnerability audit workflow (`cargo deny check advisories`, `pnpm audit`) alongside them.

## Writing tests that do not depend on timing

- **Wait on an event or condition, not a fixed sleep.** Poll or block on channels/events with an explicit deadline that states what never happened.
- **Inject clocks and hardware fakes through real interfaces.** Never add production runtime flags, public test-only bypass hooks, or `cfg`-style test branches solely to poke internal state.
- **A failed test is never just run again.** Diagnose why it failed and fix the root cause in the test or code before re-running.
- **Tests share nothing.** Use fresh temp directories, ephemeral loopback ports (`127.0.0.1:0`), and isolated environments. Never touch real device nodes (`/dev/video*`, `/dev/hidg*`, `/dev/mmcblk*`) in unit or CI tests.

## Pull requests and rules hygiene

- Land changes through a topic branch and pull request targeting `main`, with commit subjects as `type(scope): what changed`.
- Replacements name and delete what they replace in the same PR.
- Do not hard-wrap prose in Markdown; keep each paragraph on one source line.
- Keep this file short, factual, and limited to durable repository-wide rules. Move subsystem details to `docs/internals/`, local invariants to code doc comments, and step-by-step procedures to `.agents/skills/`. When a CI script or test enforces a rule, remove redundant prose here and cite the check in [`ARCHITECTURE.md`](ARCHITECTURE.md).
