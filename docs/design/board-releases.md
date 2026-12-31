# Board compatibility and release policy

A release identifies a source revision. A board identifies compatible hardware. A deployment determines which updates may replace its system.

This is the policy proposed for binary distribution. The [current rehearsal](../internals/os-and-updates.md#release-staging) inventories local images and unsigned Rugix bundles. Neither a successful build nor a support label authorizes publication or installation.

## Identities

Use one project SemVer from the Cargo workspace and one source tag `v<version>`. Qualify each target separately at that revision. An omitted board has no binary for that release. Published files and the signed release index are immutable. Adding another target or replacing an artifact requires a new release.

| Identifier | Meaning |
| --- | --- |
| Board ID | A stable hardware identity such as `gl-rm1pe`. Use lowercase letters and digits in hyphen-separated words. |
| Platform and system | Shared silicon support and Nix build architecture. Neither establishes hardware compatibility. |
| Layout version | A positive integer local to a board. Covers boot format, partitions, slot geometry, boot selection and recovery. |
| Update compatibility value | An exact-match value checked by the installed updater. Incompatible streams need values that older installations already reject. |
| Security epoch | Security generation provided by a bundle and enforced as a minimum by the running image. Scoped to a board, layout and update authority, independently of SemVer. |
| Image identity | A board-specific way to identify the running build. On the GL-RM1PE the fingerprint covers the kernel, DTB, init script and verity root. Use a digest of each file to identify its exact bytes. |

Keep the original board ID bound to the hardware already qualified under it. Assign a new ID to a revision that needs incompatible peripheral wiring, device trees or boot ROM support, even if the vendor kept the model name. Document how to distinguish the units using independent hardware information or explicit manual identification. A common SoC or matching partition labels alone are insufficient. Fail closed when identification is ambiguous.

A storage change on the same physical hardware needs a new layout version and a separate migration. A site overriding qualified partition, controller or slot settings leaves the tested layout. It must qualify its custom layout independently.

## Qualification and publication

| Level | Evidence | Eligible distribution |
| --- | --- | --- |
| Experimental | Boots on a physical target | Source and local builds |
| Preview | Recovery entry, first install, normal boot, video and input demonstrated, with operator guidance and limits | Source and local builds until an authenticated installer and local ownership setup exist, then first-install artifacts only |
| Supported | Physical update, trial failure including watchdog reset, rollback, recovery after interrupted writes, and restore verified for this layout | Verified first-install sets and signed update bundles |
| Deprecated | Named last release and retirement path | Historical releases only |

For each version, record the qualified hardware revisions, layout, level and scope of evidence. Require build, negative compatibility and applicable VM checks for every candidate. Repeat the affected physical checks for changes to hardware-facing features, boot, storage, updater or trust policy. For an unchanged hardware path, identify the prior evidence being carried forward. Exclude a target from binary distribution if its evidence is incomplete. A simulated target never qualifies a product.

## Deployment ownership

- **Site builds** pin the upstream source and supply their own NixOS modules. A project release is input to a rebuild. The operator retains the configuration, lock and recovery artifacts. Site systems trust their own update authority and exclude project update roots. Separate independent profiles with distinct roots or an authenticated profile identifier checked for exact equality when a key is shared.
- **Project builds** require a separate release profile for project roots and ownership. Keep the shared board builder free of default update roots and login keys. The current generic image has no operator key. A first installer must establish ownership locally, for example by provisioning the operator's SSH public key, without opening an unauthenticated LAN claim window. Define which persistent settings survive replacement and test their migration before distribution.
- **Changing ownership** requires a deliberate, locally recoverable transition. Never select authority from a URL, hostname or writable marker. Never publish a site image as the project installer.

## Artifacts and signing

A board defines a first-install set of one or more files. Examples include a whole-disk image for removable media or the GL-RM1PE's matched FIT and root filesystem. A managed update is a separate signed bundle. The install set and update for a given release, board, layout and profile must describe the same image identity.

Stage artifacts without private keys. An independent signer checks the approved source revision, locked inputs and build provenance against an independent rebuild or a named trusted builder. Sign approved updates on a separate system and verify them against the intended public roots. Hash the final published bytes after signing. Keep the root CA and index key offline and restrict the update signing key to the signing system.

The signed, versioned release index records the project version, source revision, board ID, hardware revisions, layout, update compatibility value, authority and profile, security epoch, supported starting versions, qualification level and evidence, architecture, image identity and artifact roles. Each file has a unique name, byte length and SHA-256. Record the Rugix bundle hash separately from the file digest. Publish the complete verified set together.

- **First installation.** Obtain the index verification key independently of the download. The index signature authenticates the install set and the update roots embedded in it. Protect that key to the same standard as the update root, but never install it as an update root. Verify every file before writing. Check the running device and existing partitions for an in-place install. For an offline install, require explicit board selection and confirm the destination medium and capacity. The existing installer checks operator confirmation, file integrity and partition targets. It has no signed index verifier.
- **Updates.** The index selects a download. Every managed installation, including from a local file, must independently verify its bundle with the installed trust policy. A file checksum, staging inventory or index signature alone cannot authorize an update. Keep explicit operator-supplied Rugix hashes outside the managed channel pending separate compatibility testing. Raw-pair staging is privileged local installation or recovery. Its integrity checks do not authenticate a publisher or enforce the managed compatibility and epoch policy. Reinstalling an older raw image also restores its older policy.

## Compatibility and transition

Today the installed [Rugix rules](../../os/modules/immutable-appliance.nix) check the exact `kvmkit.board` value and security epoch. On the original GL-RM1PE layout this value is `gl-rm1pe`. A signed bundle can be older at the same epoch. Layout and profile identity are not enforced today.

For a new managed stream, keep the public board ID stable and allocate a distinct signed compatibility value wherever an old updater must reject that stream, including the first managed layout if incompatible with legacy systems. A new optional field alone cannot protect an older installation. New systems must also reject bundles with missing or mismatched layout, authority or profile and any epoch below the installed floor. Test rejection in both directions before any slot write, including the case where two profiles share the same hardware and signing root.

1. **Before staging**, verify the signature, compatibility, permitted starting version and payload bounds. Require a committed active system, valid persistent storage, reconciled boot state, correct backing devices and an intact bootable fallback. Stop on an armed or ambiguous boot selection.
2. **Before requesting a trial**, verify the staged payloads, their format, correspondence and readback. The board controller owns one-shot selection. Keep shared persistent data readable by the previous system throughout the rollback window. A destructive layout or state change requires separate reprovisioning with a verified backup.
3. **Before committing**, require operator-confirmed access or an independent reachability gate for ownership, networking, firewall, VPN or credential changes. The GL-RM1PE uses [operator confirmation](operator-confirmation.md). Older candidates can commit automatically. A transition image must hold that automatic commit and have proven local recovery before testing begins.
4. **Before enabling the channel**, transition existing installations through an operator-approved build on their original layout. If delivered as a bundle, the transition must satisfy the existing compatibility value while the system it installs enforces the new value. Confirm the new enforcement and the retained return path. Never infer layout or ownership from an old board ID alone. A layout migration must declare its recovery method and switch the enforced identity at completion.

## Rollback and rotation

A failed one-shot trial can fall back to the original primary until promotion begins. On the GL-RM1PE an interrupted primary write instead boots recovery for [reconciliation](../internals/boot-rm1pe.md#bcb-ordering). After promotion both FITs select the new system. The old root half alone cannot boot it back. Returning to a previous system requires reinstallation.

A managed return is explicit and must satisfy the current board, layout, profile, authority, epoch and certificate policy. Verify the policy **inside** the recovery image as well as its signed bundle. Preserve current roots, profile and compatibility rules with an epoch floor no lower than the installed floor. Rebuild an older software version under that policy when necessary. Re-signing an old system can reinstate a retired root or an obsolete floor. Test the return path before conversion, raising the epoch or retiring a root. If this is impossible, require a proven independent recovery route. The managed channel has no downgrade override. Automatic updates must move forward in project version and respect signed withdrawals. A withdrawal can stop distribution but cannot recall local copies.

Rotate roots with an overlap release authorized by the previous policy. Retain that release as a required intermediate step for devices that missed it. Check the return path at certificate expiry and verify the new authority before retirement. A new signing certificate alone does not revoke an old one. On compromise, use an independent trusted path to remove the issuing root or enforce explicit revocation. Treat devices trusting the old certificate as affected until they commit that change, including during an overlap. If no trustworthy authorization path remains, require independent local recovery.
