# Operator confirmation for GL-RM1PE trials

A successful local HTTPS probe does not prove that an administrator can reach the new system. Today, booting a valid new recovery FIT with a managed primary, persistent storage and successful local health checks can call `rugix-ctrl system commit` and replace primary boot before an operator has verified access. A normal reboot then selects the new system again.

## Decision

Require explicit promotion of a changed GL-RM1PE image. Use the same candidate for a fallback test and the final promotion. Keep the health checks, controller lock, FIT and root filesystem verification, board layout, boot environment, update signature policy and initial stock installation procedure. Other boards retain their own commitment policy.

The operator has administrative access over a verified management channel. The expected FIT SHA-256 comes from the independently checked deployment build. A hash identifies bytes. It cannot authenticate their source. Only an administrator can authorize promotion. Trusted root can already write flash directly. There is no new network API, reusable approval file or flag in persistent state.

## State transitions

1. Before a trial, verify the active, committed system and its primary FIT, storage geometry, disarmed recovery flag and retained recovery artifacts. Stage a checked pair only to the inactive root half and recovery FIT. Keep primary boot intact. The board controller selects recovery once.
2. Reconcile an interrupted promotion before running health checks. An armed boot control block (BCB) means an existing protected promotion must finish with the matching verified recovery image. A pending one-shot selection by itself never authorizes promotion.
3. Run the existing local health checks. On GL-RM1PE the automatic path may commit only when the running identity matches the primary FIT. The controller checks again under its existing lock. A bare Rugix commit cannot promote a different image. A healthy trial stays at `committed=0` and logs that it is waiting for confirmation. A failed check cannot turn the marker on. Initial installation still requires the explicit installer.
4. Verify trusted HTTPS, a fresh pinned SSH login, the intended remote route, console operation and the exact running image independently. During qualification, reboot normally without confirmation, prove return to the previous primary and its committed root, then repeat the one-shot trial with the same pair. Do not stage another image while a trial is pending.
5. An explicit root action names the expected recovery FIT SHA-256 and runs the same health checks again. Do not accept a mismatched image, unhealthy system, unknown BCB or invalid managed primary. Use the existing explicit promotion path without initial-install permission. It binds the verified recovery snapshot to the running boot fingerprint and verity root, holds the controller lock, arms and reads back the persistent recovery BCB before writing primary, verifies readback and only then clears the BCB. Record commitment through the existing Rugix and health-marker path. Confirm the normal boot separately.

Before promotion an ordinary reset selects the unchanged primary. Once the BCB is armed, finish the protected transaction. A loss of power after clearing it can leave bookkeeping stale until a normal boot. After promotion, the retained old filesystem alone cannot restore the previous installation. Returning to it requires a verified pair and a separate reinstall under its applicable trust policy. A previous build can have different automatic promotion behavior.

## Verification

Use the real controller on ordinary files to cover a healthy trial, an attempted bare commit, mismatched identity, confirmation, repeated normal boot, interrupted promotion and return without confirmation. Exercise the health policy and failed health gates in a VM. Verify the downstream site image separately. Physical recovery, reachability, fallback and normal boot require a board run. Never infer those results from the file-backed or VM checks.
