# Board compatibility and release policy

A release identifies a source revision. A board identifies a hardware target. A deployment determines which updates may replace its system. A single GL-RM1PE with a site-defined network and operator key already makes all three distinctions necessary.

This document proposes the policy for distributing binaries. The [current builder](../internals/os-and-updates.md) produces local images and unsigned Rugix bundles. A build, a matching checksum or a support label grants no permission to publish or install one.

## Version and board identity

Use one project SemVer from the Cargo workspace and one source tag `v<version>`. A tag can qualify a subset of boards. Omission of a target means there is no binary for it at this version. Never substitute an older build under a new name. Correct a published artifact in a new release.

| Identifier | Meaning |
| --- | --- |
| Board ID | Stable installation target, such as `gl-rm1pe`. Never reuse it for a different machine. |
| Platform and system | Shared silicon support and Nix build architecture. Neither establishes device compatibility. |
| Layout version | Positive integer scoped to a board. Identifies an exact boot, storage, slot and recovery contract. |
| Security epoch | Minimum allowed security generation for the update stream. SemVer and build time do not raise this floor. |
| Image identity | Identifies one built system. On the GL-RM1PE this is the verified boot fingerprint. File digests identify the exact transferred bytes. |

A marketing revision can share a board ID only after confirming equivalent hardware identification, boot path, partition geometry, peripheral wiring and recovery. Use distinct IDs when revisions require different images that cannot be safely interchanged. A layout change on the same supported hardware requires a new layout version and a separately reviewed migration. The ordinary updater must reject it before staging. Operators should never have to choose by CPU architecture alone.

## Qualification

| Level | Evidence for a board |
| --- | --- |
| Experimental | A board boots on physical hardware. Bring-up and recovery are still under investigation. |
| Preview | First install, normal boot, video and input have been demonstrated. Operator instructions and verification limits are published. |
| Supported | Maintained build and test coverage plus physical update, rollback, interrupted promotion and restore evidence for the supported layout. |
| Deprecated | Existing target retained with a documented retirement path and last supported revision. |

Record the source revision, hardware revision when identifiable, tested layout and scope of evidence with each qualification. A preview of a board does not automatically qualify the next image. Simulated targets exercise the builder and never appear as supported products. Runtime media and input controls depend on the actual backend and configuration.

## Deployment ownership

The same board can run builds with different SSH access, networking, VPNs, certificates and switch mappings. A generic root filesystem can leave a custom installation unreachable even when its signature and board ID are valid. Local health checks can pass in that state.

- **Site builds** pin an upstream input and build with site modules. The operator controls update authorization and retains the exact configuration, lock and fallback pair. A project release is an input to a rebuild. A site may use a dedicated signing root or authorize an exact bundle digest through its own trusted channel. Separate independent site profiles using distinct signing authorities or an authenticated profile identifier if a key is shared.
- **Project builds** need a first-run ownership mechanism, a defined set of persistent settings and tested migrations for those settings. A project image must not contain a maintainer login key or default password. Never publish a template-derived site image as the generic installer. Today the generic GL-RM1PE image contains no operator key.
- **Changing ownership** requires an explicit, locally recoverable reprovisioning procedure. A hostname, download URL or mutable marker under `/persist` cannot authorize a switch between the two.

## Artifacts and publication

Build an inventory from the board registry. Record the source commit, project version, board and layout identity, epoch, architecture, artifact role, filename, byte length and digest. Identify custom builds separately from project distribution. Keep a first-install pair together. Keep updates in their native signed bundle format. A raw FIT, root filesystem or unsigned bundle on its own is never a public release.

Stage without signing credentials. On a separate signing system, verify the candidate against the reviewed revision and build inputs, sign each approved update bundle, then hash the **final signed files** and create a versioned release index. Sign the index separately, binding filenames, roles, compatibility metadata, source identity and digests to the same release. Publish the complete verified set together. Never reuse unsigned staging digests for signed artifacts or publish a stale `signed = false` build record as a release index.

The index selects a download. It cannot replace verification of the update itself. A first installer must verify the signed index and the exact pair, confirm hardware identity independently of the downloaded files and validate partition geometry before writing. Unknown or ambiguous hardware needs manual identification and separate bring-up. The existing first-install script takes a board confirmation and verifies the pair and targets. It does not implement a signed index verifier.

## Update acceptance and transition

The current [Rugix compatibility rules](../../os/modules/immutable-appliance.nix) require a board and security epoch. The bundle supplies both. The default trust-root list is empty. The current board ID does not distinguish installation owners or layouts.

For a managed binary channel, require authenticated board **and layout** equality, the correct installation authority, an acceptable epoch and a supported starting state before the first target write. Enforce these conditions in the installed system and signed bundle metadata so a local file follows the same policy as a download. Reject missing, unknown and mismatched values. Check fit and size constraints, backing devices and an intact fallback before touching an inactive slot. The [RM1PE boot contract](../internals/boot-rm1pe.md#bcb-ordering) continues to govern trial and promotion.

Existing installations have no authenticated layout or ownership fields. Do not infer either from a matching board name. Do not distribute an incompatible layout under the old compatibility identity. Provision new enforcement through an operator-approved, exact-image transition on the original layout. Verify the resulting boot state, access and update policy before enabling managed updates. Keep unconverted installations on their pinned build path. Test both directions of incompatibility, including an older updater offered a future bundle.

Provision public trust roots independently of the download being verified. Keep private keys outside the Nix store and build jobs. Separate release-index signing from board update signing. Rotate roots with an overlap release authorized by the previous trust policy, test recovery with the new roots, then retire the old roots. If the existing authority cannot be trusted, require independent recovery rather than a network-delivered replacement root. A valid signature by itself does not establish freshness. Define rollback and replay policy, including the ability to return to the last known-good image, before enabling unattended updates.
