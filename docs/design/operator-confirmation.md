# Operator confirmation for GL-RM1PE trials

A local HTTPS probe can succeed even when an administrator cannot reach the new system. On builds through `3fbb87d`, local health alone can trigger a Rugix commit that replaces the primary boot image. A normal reboot then selects the new system again.

## Decision

Require explicit promotion of a changed GL-RM1PE image. This changes unattended upgrade behavior on that board. It preserves the partition layout, update verification policy, initial stock installation procedure, FIT, boot environment and persistent state schema. Other boards retain their own commitment policy.

Only a trusted administrator with a verified management channel authorizes promotion. The operator must verify remote access independently. A root-only systemd action takes the expected FIT SHA-256 from the trusted deployment build and survives the SSH session ending. There is no new network endpoint, persistent approval flag or reusable approval file. Root already has direct access to flash and the low-level tools.

## Entry conditions

The trial runs its own software. Confirm that the candidate includes this policy. An older primary can still be a fallback if shared persistent data remains compatible. Trialling an older auto-promoting build in the other direction can immediately overwrite a good primary.

Start with a healthy committed system, matching verified primary FIT and root, clear BCB, no outstanding one-shot request, correct backing devices and verified recovery artifacts. Keep independent power control or physical access available. A locally healthy but unreachable trial can stay up indefinitely. There is no reboot timer.

- **Signed channel.** A configured deployment authority verifies the update through Rugix. Obtain the matching FIT digest from the trusted build or authenticated inventory. For an ordinary disarmed installation, `pre_install` rejects an outstanding one-shot request before any reconciliation. It verifies the inactive target group and requires the running primary. Both `post_install` and one-shot selection verify the recovery FIT against the target root mapping. The operator must still verify partition geometry, intended build and remote access.
- **Privileged site installation.** An operator can stage a verified pair locally with the board controller. This raw path has no CMS or epoch enforcement. Check provenance, board, profile, layout, epoch, inactive target and full pair explicitly. Do not use it as a substitute for signed updates on a managed channel. The expected digest covers the FIT extent reported by `verify-trial-pair`, excluding partition padding.

Use one update process at a time. The controller lock covers a raw staging transaction and individual Rugix callbacks. It cannot span Rugix’s own writes between those callbacks. Never run a raw staging command, another installer or a reboot concurrently with an update.

Keep the primary intact. Both `stage-trial` on an installed system and Rugix installation refuse new staging on degraded persistence, an outstanding one-shot request or a running identity different from primary. These preconditions do not prevent reconciliation of an already protected write. Verify the selected recovery FIT against the target root half after a Rugix install and before a managed one-shot reboot. The stock first-install request has no running slot record or device-mapper halves. Its temporary request still requires a valid recovery FIT and a clear BCB. A one-shot request selects recovery once. After verified return to primary, an abandoned candidate can be replaced. Neither a saved slot record nor a pending request authorizes promotion.

## Health and confirmation

The controller uses the `misc` lock for decisions and writes. Only a protected promotion may arm the persistent recovery request on a managed unit. A stray request can also trigger reconciliation. Never arm the BCB for a trial. Reconciliation runs before health and finishes an interrupted write with a verified matching recovery FIT even if subsequent health checks fail. After a power cut between BCB clear and state save, repair stale default metadata only if the running identity matches the verified primary. Rugix can skip its commit callback when the active and default groups agree.

The automatic health unit distinguishes three outcomes after reconciliation. An active/default mismatch alone cannot identify a safe trial. The boot fingerprint binds the kernel, DTB, init script and verity root. It does not identify every byte of the FIT. Use distinct running identities and the exact recovery FIT digest for a managed change.

| Condition | Result |
| --- | --- |
| Local checks pass, BCB clear, verified primary matches the running identity | Run the normal Rugix commitment and atomically record `committed=1` after success. |
| Local checks pass, BCB clear, valid different primary and verified recovery matches the running identity | Log that confirmation is required. The oneshot succeeds and remains active with `committed=0`. Restarting it repeats the hold. |
| All other states, including mismatched recovery, invalid primary, failed local checks or an armed or unknown BCB | Fail the health check with a nonzero exit. A failed dependency can prevent the unit from starting. Neither records commitment. A stock primary still requires the first-install procedure. |

A bare controller `commit` can save bookkeeping only for the active, verified primary with a clear BCB. It never writes primary or the BCB. The explicit action `systemctl start kvmkit-confirm-trial@<fit-sha256>.service` requires the ordered health unit, reruns the local health predicates and calls `rm1pe-bootctl promote --expected-fit-sha256` without initial-install permission. The controller checks the approved digest and running identity under lock and uses the existing [BCB ordering](../internals/boot-rm1pe.md#bcb-ordering). A retry after BCB clear repairs bookkeeping without rewriting primary or the BCB when the verified primary already has the exact approved FIT SHA-256 and matches the running identity.

A successful promotion is followed by the ordinary Rugix commit and marker update. An error or a lost SSH connection does not prove that primary is unchanged. Inspect the controller status, BCB and both images. An armed BCB blocks new confirmations. Finish the protected transaction by reconciliation, even if primary is torn. A marker of 1 is not proof of a normal boot. Confirm that boot independently.

Before promotion a normal reset selects the unchanged primary. Check the original fingerprint and root hash on return. If both root halves have the same verified content, the slot letter can change. This does not undo shared state changes. After promotion the retained old root half alone cannot restore the previous system. Returning requires a separately verified reinstall under the applicable authority, floor and confirmation policy.

## Verification

Test the controller on files, including refusal of bare commit, invalid images, stale bookkeeping, explicit promotion and interrupted writes. The ARM64 file-backed test must show that a bare Rugix commit cannot promote, and that confirmation precedes successful commitment. Exercise the real health unit in a VM for automatic and held trials, rechecks, approval and failed gates. Physical qualification separately requires an unconfirmed return to primary, a repeat trial with the same bytes, explicit promotion and normal boot.
