---
name: kvmkit-review
description: >-
  Adversarial self-check and pull-request review standard for kvmkit. Read
  before reviewing a pull request or self-checking non-trivial changes.
---

# kvmkit review standard

Review every non-trivial change adversarially against [`ARCHITECTURE.md`](../../../ARCHITECTURE.md), [`AGENTS.md`](../../../AGENTS.md), the matching guides in `docs/internals/`, [`.github/review-tiers.toml`](../../../.github/review-tiers.toml), and (for boot/kernel/board changes) [`.agents/skills/kvmkit-hardware/SKILL.md`](../kvmkit-hardware/SKILL.md).

## Review mindset

- **Try to break the code.** Construct concrete failing inputs, power-loss windows, kernel-panic/reboot paths, concurrent HID races, browser disconnect sequences, and malformed network payloads against the actual diff rather than summarizing or rubber-stamping the author's claims.
- **Judge taste, seams, and simplicity alongside correctness.** Check naming, module boundaries, control flow, and readability. Ask what can be simplified, consolidated, or deleted—prefer the smallest design that holds every guarantee. Flag localized workarounds that hide a broken seam.
- **Delete-only pass first on two-vendor PRs.** On Tier-1 (`review:two-vendor`) PRs, the taste ≥ 7 reviewer runs a deletion and simplification pass first while the second reviewer targets crash, power-loss, concurrency, and security counterexamples.
- **Replacements delete what they replace.** If a PR replaces a mechanism, script, or helper, verify the superseded path is deleted in the same PR.
- **Weigh findings against code.** Treat bot comments, CI summaries, and prior review notes as evidence to verify against the actual implementation, not authority to obey blindly.

## High-risk paths (`.github/review-tiers.toml`)

Changes matching `.github/review-tiers.toml` require **two independent adversarial reviews from two different model vendors**:

- Bootloader, FIT packaging, DTB, and board storage layouts (`boards/**`, `platforms/**`, `scripts/*fit*`, `scripts/*flash*`, `scripts/*install*`, `scripts/*boot*`)
- Initramfs, `dm-verity`, image assembly, and `rugix-ctrl` A/B boot controller (`os/initramfs/**`, `os/updater/**`, `os/verity/**`, `os/image/**`, `os/boot/**`)
- USB HID, gadget composition, virtual media, and external KVM switch control (`daemon/**/hid*`, `daemon/**/gadget*`, `daemon/**/switch*`, `daemon/**/media*`)
- Authentication, TLS, credentials, and secret boundaries (`daemon/**/auth*`, `daemon/**/tls*`)
- Licensing and CI/guardrail definitions (`REUSE.toml`, `LICENSES/**`, [`docs/internals/licensing.md`](../../../docs/internals/licensing.md), `.github/review-tiers.toml`, `.github/workflows/**`)

## Core guarantees

A finding **blocks** when, in ordinary use, it breaks one of `kvmkit`'s five guarantees, fails to do what the change claims, regresses working behavior, crosses a threat-model or clean-room licensing boundary, or leaks private data:

1. **Power-loss safe updates:** A power cut, crash, or failed health check never bricks a board. Any write to the primary boot slot happens only after the persistent fallback BCB is set and verified.
2. **Verified immutable root:** Production rootfs mounts run read-only under `dm-verity` with corruption set to reboot/fallback; unverified blocks are never executed.
3. **Honest switch state:** Unconfirmed external KVM switch port state is never presented as active port truth—UI and API separate *last requested port* from *observed video-transition evidence*.
4. **No stuck HID state:** Client disconnects, tab blurs, input switches, paste/key-hold cancellations, and CLI overrides release held keys cleanly under one serialized HID lock.
5. **Strict secret and network hygiene:** Credentials, TLS keys, and session tokens never appear in logs, `/metrics`, unauthenticated routes, or images.

Every blocking finding names which guarantee or boundary it breaks and gives the concrete trigger sequence. A review with no blocking findings approves and lists non-blocking items separately.

## Usage and threat model

- **Ordinary use:** One operator managing personal or homelab racks over private LAN, VPN (Tailscale/NetBird/WireGuard), or direct local console; power loss or Ethernet disconnect at any moment (including mid-update or mid-key-hold); HDMI disconnect/EDID renegotiation; target host BIOS/UEFI POST re-enumerating USB HID; desktop and mobile browsers (Chromium, WebKit, Firefox).
- **Enforce real boundaries strictly:** Authenticated control and video/HID routes, constant-time secret comparison, `0600` key permissions, read-only rootfs under `dm-verity`, signed update bundles verified before applying, strict web CSP with zero inline scripts or external CDNs, and clean-room MIT licensing.
- **Reject speculative complexity:** Do not invent multi-tenant RBAC, cloud telemetry, or hardware-unbacked abstractions outside the threat model. Note honestly where vendor boot ROMs accept unsigned U-Boot (limiting `dm-verity` to runtime/remote tampering rather than physical eMMC rewrites).

## Finding dispositions and delta re-review

Every review finding must take one of five explicit dispositions (never silently dropped):

1. **Fix:** Implement in the PR (required for valid in-scope blockers).
2. **File (`filed as #N`):** Only for a valid blocking-grade finding outside the PR's scope.
3. **Accept (known limit):** Non-blocking finding recorded as one line under `Known limits` in the matching `docs/internals/<area>.md` with reviewer agreement and listed in the PR description.
4. **Escalate:** Valid out-of-scope or scope-expanding finding raised factually to the owner (serious data-safety, bricking, security, or crash findings are raised in chat in the same turn).
5. **Reject:** Concrete written reason why the premise is false, unreachable, or outside the threat model (never merely "out of scope"; "valid, not worth doing now" is allowed only for non-blocking style nits).

After pushing fix commits (batched into one push per review round), run **delta-only re-review** using `git range-diff <prev-base>..<prev-head> <new-base>..<new-head>` plus directly affected callers and unresolved prior findings. Pause and regroup with the owner before starting a third blocking-fix round.

## Hardware and UI verification checks

- **Hardware claims:** Any PR touching kernel, FIT, initramfs, `dm-verity`, updater, V4L2/MPP, ALSA, or USB HID/gadget must clearly state what was verified statically, in VM/QEMU, and on live hardware. Mocks alone never prove hardware behavior.
- **UI claims:** Any PR touching `web/` must verify seams/alignment, zero layout shift on state changes, strict CSP, and desktop (`1440×900`), compact (`728×560`), and phone (`390×844`) viewports using realistic invented host names.
- **Public-ready scrub:** Confirm zero real homelab hostnames, private IPs, MAC addresses, local user paths, or GPL/PolyForm code snippets entered the diff.
