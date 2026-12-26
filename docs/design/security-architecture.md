# Security architecture

> Status: **Pre-implementation security design (verified across 4 independent reviews + delta re-check).** This document defines the threat model, trust boundaries, authentication, unified principal and HID ownership lifecycle, session transport, secret handling, local control IPC, virtual media isolation, and signed update trust chain for `kvmkit` before implementation. As each mechanism ships, move settled implementation details into `docs/internals/`.

## Usage and threat model

`kvmkit` runs on dedicated 64-bit IP-KVM appliances operated by a single administrator (or small trusted operator team) managing servers over a private LAN, VPN overlay (Tailscale, NetBird, or WireGuard), or direct local console. The appliance sits in an out-of-band position with keyboard, mouse, video, and optional read-only USB mass-storage access to attached hosts.

### In-scope threats

- **Compromised or untrusted network neighbors on the management LAN or VPN:** An attacker who can reach the KVM HTTPS, WebSocket, or WebRTC ports without valid credentials must not view video, inject HID input, switch ports, attach media, or extract secrets.
- **Browser-based attacks (XSS, CSRF, clickjacking, cross-origin WebSocket hijacking):** A malicious website visited in the operator's browser must not drive the KVM API or WebSockets, embed the console in a frame, or steal session credentials.
- **Credential brute-force and replay:** Offline or online password guessing, TOTP replay within a valid time window, session fixation, and secret leakage through logs, error responses, crash reports, or metrics.
- **Unauthorized, tampered, downgraded, or cross-board OS updates:** Man-in-the-middle update servers, compromised mirrors, replay of older vulnerable signed bundles, cross-board bundle swaps, and bit flips or tampering in the read-only `/nix/store` image.
- **Compromise of the KVM daemon process (`kvmkitd`):** A bug in video capture, WebRTC parsing, or HTTP handling must not grant arbitrary OS modification, persistent backdoor credential writes, firewall changes, SSH key injection, writable media mounting, or shell execution.
- **Power loss or crash during updates or HID operations:** Power loss mid-update must never leave a board unbootable, and abrupt disconnects, browser tab blurs, tab takeovers, or credential revocation must never leave modifier keys or paste/BIOS-hold jobs stuck on a target host.

### Out-of-scope threats and honest hardware limits

- **Physical access and root compromise on boards with unsigned bootloaders:** On GL.iNet Comet PoE (GL-RM1PE), stock vendor U-Boot runs untouched and SoC OTP secure-boot fuses are not burned. Physical access (including holding the external GPIO 188 reset button to enter unauthenticated U-Boot HTTP failsafe or `rockusb` OTG loader mode) or existing root execution on the appliance can replace both the kernel FIT and its pinned `dm-verity` root hash on eMMC. On this board, `dm-verity` plus signed `rugix-ctrl` bundles defend against remote/update-channel tampering, unprivileged runtime persistence (such as a compromised `kvmkitd`), and storage corruption rather than physical evil-maid flash rewrites.
- **Multi-tenant RBAC and public-internet direct exposure:** `kvmkit` does not implement multi-tenant user isolation, reverse-proxy header trust, or cloud relay brokers. Operators needing remote access attach a composable VPN module (`vpn-tailscale`, `vpn-netbird`, `vpn-wireguard`).
- **Compromised target host attacking the KVM over USB/HDMI:** The target host controls USB enumeration and HDMI EDID/video signals; `kvmkitd` must handle malformed or stalled USB/V4L2 responses without hanging or panicking, but physical electrical attacks over USB/HDMI are out of scope.

## Privilege and process boundaries

`kvmkit` splits system administration from KVM data-plane handling across strict OS boundaries:

```text
+-----------------------------------------------------------------------+
|  Browser (Svelte 5 SPA, strict CSP, zero external origins)            |
+-----------------------------------+-----------------------------------+
                                    | HTTPS (TLS 1.2+) / WSS / WebRTC ICE-lite (1 UDP port)
+-----------------------------------v-----------------------------------+
|  kvmkitd (Rust, unprivileged `kvmkit`, CAP_NET_BIND_SERVICE if <1024) |
|  - Owns: V4L2/MPP video, ALSA audio, /dev/hidgN, pre-delegated        |
|          configfs USB gadget nodes (lun.0/ro stays root-owned = 1),   |
|          read-only media images, session/token validation, web UI     |
|  - Reads root-owned auth.json (0640 root:kvmkit); never modifies auth |
|  - Accepts systemd socket-activated /run/kvmkit/control.sock          |
|  - Private RuntimeDirectory=kvmkit-daemon; zero outbound net / shells |
+-----------------------------------+-----------------------------------+
                                    | Local IPC (SO_PEERCRED uid == 0)
+-----------------------------------v-----------------------------------+
|  kvmkitctl (Rust CLI run as root over SSH; never opens /dev/hidgN)    |
+-----------------------------------------------------------------------+

+-----------------------------------------------------------------------+
|  Immutable NixOS base (tmpfs / + read-only EROFS dm-verity /nix/store)|
|  - Root-owned /run/kvmkit-boot/{active-slot,verity-roothash} (0755)   |
|  - Root oneshot kvmkit-usb-gadget.service (Before=kvmkitd.service)    |
|  - nftables fail-closed firewall (1 TCP + 1 UDP console port, zero    |
|    outbound from UID kvmkit), key-only OpenSSH, chrony (NTS), wdt     |
|  - security.acme / lego (installs 0600 kvmkit:kvmkit key + SIGHUP)    |
|  - rugix-ctrl (userspace A/B update verification + slot install)      |
|  - board boot controller (rm1pe-bootctl, Rust, BCB + FIT promotion)   |
+-----------------------------------------------------------------------+
```

- **Unprivileged daemon hardening:** `kvmkitd` runs as dedicated `User=kvmkit`, `Group=kvmkit` with `CapabilityBoundingSet=` and `AmbientCapabilities=` limited strictly to `CAP_NET_BIND_SERVICE` when binding an HTTPS port below `1024` (and empty otherwise, avoiding host-wide `ip_unprivileged_port_start` relaxation), `NoNewPrivileges=true`, `ProtectSystem=strict`, `ProtectHome=true`, `PrivateTmp=true`, `RestrictSUIDSGID=true`, `LockPersonality=true`, `SystemCallFilter=@system-service`, and `DevicePolicy=closed`. Device access uses exact systemd device groups and paths (never shell globs): `DeviceAllow=char-video4linux rw`, `DeviceAllow=char-media rw`, `DeviceAllow=char-hidg rw`, `DeviceAllow=char-alsa rw`, `DeviceAllow=char-dma_heap rw`, and `DeviceAllow=/dev/mpp_service rw`. Writable paths are strictly limited to its isolated `RuntimeDirectory=kvmkit-daemon` (`0700 kvmkit:kvmkit`), `/persist/kvmkit/state` (`0700 kvmkit:kvmkit` for runtime TOTP replay counter and self-signed fallback key), `/var/lib/kvmkit/media` (`0750 kvmkit:kvmkit` on `media` partition), and the pre-delegated configfs gadget paths listed explicitly in `ReadWritePaths=`.
- **Separated runtime directories:** Root-owned `/run/kvmkit-boot` (`0755 root:root`, created by initramfs) holds `active-slot` and `verity-roothash`. Root-owned `/run/kvmkit` (`0750 root:kvmkit`, managed by `kvmkitd.socket` and `tmpfiles.d`) holds `/run/kvmkit/control.sock`. `kvmkitd.service` never sets `RuntimeDirectory=kvmkit`, preventing daemon restarts from removing `control.sock` or boot-slot state and preventing a compromised `kvmkitd` from tampering with either path.
- **Dedicated root gadget unit and `udev` delegation:** A separate root oneshot unit (`kvmkit-usb-gadget.service`, ordered `Before=kvmkitd.service` and bound via `Requires=kvmkit-usb-gadget.service`) initializes the pure-HID (`00/00/00`) configfs gadget before `kvmkitd.service` starts—ensuring Linux `f_hid` registers the `"hidg"` character major in `/proc/devices` and configfs paths exist before systemd builds `kvmkitd`'s cgroup BPF device filter and mount namespace. The setup unit pre-creates `functions/mass_storage.0` (left unlinked from `configs/c.1`), writes `1` to `functions/mass_storage.0/lun.0/ro` leaving `ro` owned `root:root` (`0644`) so `kvmkitd` cannot flip read-only mode off, and `chown`s only `UDC`, `configs/c.1`, and `functions/mass_storage.0/lun.0/file` to `kvmkit:kvmkit`. A `udev` rule assigns `OWNER="kvmkit", GROUP="kvmkit", MODE="0660"` to `/dev/hidg*` so UDC unbind/rebind cycles recreate HID nodes cleanly.
- **Zero shell execution and zero outbound network calls:** `kvmkitd` embeds no web terminal, never spawns shells from HTTP/WebSocket handlers, and opens zero outbound TCP/UDP/DNS connections (zero STUN, TURN, telemetry, or remote URL fetching). `nftables` drops all outbound connections from UID `kvmkit`.

## Authentication, credentials, and unified principal lifecycle

### Credential authority and bootstrap

- **No default credentials:** Official images and `kvmkitd` ship with zero baked-in passwords, TOTP secrets, or API tokens.
- **Root-owned credential authority:** Mutable operator credentials live in `/persist/kvmkit/auth.json` owned `root:kvmkit` with exact mode `0640` (read-only to `kvmkitd`). `kvmkitd` has zero HTTP/WebSocket endpoints that mutate passwords, TOTP seeds, or API tokens, preventing a compromised daemon from writing persistent backdoor credentials.
- **Declarative vs. mutable precedence and strict file validation:** When declarative NixOS/SOPS credentials are configured via `auth.declarative_path` (for example `/etc/kvmkit/auth-declarative.json`), that file is mandatory and authoritative: if the configured file is missing, unreadable, malformed JSON, or fails exact ownership/mode checks (`uid == 0`, `gid == kvmkit`, exact mode `0640` or `0440` with no extra permission/special bits `mode & 0o7777`), `kvmkitd` fails closed and refuses authentication rather than silently falling back. Any field set declaratively overrides `/persist/kvmkit/auth.json`, and `auth.declarative_only = true` disables mutable credentials entirely. On Linux, `/persist/kvmkit/auth.json` enforces the same strict ownership and exact mode (`uid == 0`, `gid == kvmkit`, exact mode `0640` or `0440`) before loading.
- **Atomic CLI credential updates:** `kvmkitctl auth` runs as `root` over SSH (even when `kvmkitd` is stopped), reads passwords only from a hidden TTY prompt or explicit `--password-stdin` (never CLI argv), writes `/persist/kvmkit/auth.json` atomically (`tmp` + `chown root:kvmkit` + `chmod 0640` + `fsync` + `rename` + parent dir `fsync`), and notifies a running `kvmkitd` via local IPC to reload credentials and revoke invalidated principals immediately.
- **Fail-closed uninitialized state:** If neither declarative nor mutable credentials exist, all authenticated endpoints return `503 Service Unavailable` (`auth_not_configured`). There is no unauthenticated first-run LAN claim window. In `--mock` development mode, the operator supplies an explicit local credential via `--mock-password-file` or `KVMKIT_MOCK_PASSWORD`; `kvmkitd` never logs generated passwords, tokens, or session cookies.

### Password, TOTP, and login rate limiting

- **Password KDF:** Argon2id (`t=3`, `m=65536` KiB, `p=1`, 16-byte random salt, 32-byte key), verified with `subtle::ConstantTimeEq`. Concurrency is strictly bounded by a semaphore of **1** active Argon2id verification with a waiting queue cap of **4** (immediate `429 Too Many Requests` beyond), capping peak password-hashing RAM to 64 MiB on 1 GiB appliances.
- **Optional TOTP (RFC 6238):** HMAC-SHA1, 6 digits, 30 s step, allowed skew ±1 step. The TOTP seed is enrolled exclusively via `kvmkitctl auth totp-init` over SSH and stored in root-owned `auth.json`. Per RFC 6238 §5.2, the last accepted time-step counter (`last_accepted_step`) is serialized under a mutex and persisted atomically (`tmp` + `0600` + `fsync` + `rename` + dir `fsync`) to `/persist/kvmkit/state/totp-state.json` **before** authentication succeeds; any code at step `<= last_accepted_step` is rejected.
- **Login rate limiting:** Per-source-IP bounded token bucket with exponential backoff on failures, keyed strictly on the TCP socket peer address (`RemoteAddr`; never trusting `X-Forwarded-For` or `Forwarded`), stored in a bounded LRU map (max 1024 entries) so varied source addresses cannot exhaust memory. All failed login attempts return a uniform generic error (`401 Unauthorized`, `invalid_credentials`).

### Browser sessions and scoped API tokens

- **Browser session cookies:** 32 random bytes from OS CSPRNG (`base64url`), issued fresh on every successful login (eliminating session fixation), stored in `kvmkit_session` with `HttpOnly; SameSite=Strict; Path=/`, plus `Secure` whenever TLS is enabled (default). Plain HTTP is permitted only when explicitly launched with `--insecure-http` bound strictly to loopback (`127.0.0.1` / `::1`). Server stores only `SHA-256(token)` in memory, capped at **16** active browser sessions (deterministically evicting the oldest session on overflow and running full teardown on the evicted session). Default lifetimes: 8 h idle timeout, 24 h absolute lifetime.
- **Scoped API tokens:** Format `kvmk_<16-hex-id>_<43-char-base64url-256bit-secret>`. Server looks up `<id>` and compares fixed-length 32-byte `SHA-256(secret)` in constant time (`subtle::ConstantTimeEq`), returning uniform `401 Unauthorized` for missing, expired, or invalid tokens. Optional expiry timestamps are enforced on every request and periodically swept.
  - `readonly`: `GET /api/capabilities`, `GET /api/status`, `GET /api/snapshot` (explicitly grants target screen capture), `GET /api/media`.
  - `console`: all `readonly` routes plus `/api/ws/video`, `/api/ws/control`, `/api/webrtc/offer`, `/api/hid/*`, `/api/switch/*`, and `POST /api/video/idr`.
  - `admin`: all `console` routes plus `/api/video/config`, `/api/display/edid`, `/api/usb/reconnect`, `POST /api/media/upload`, `POST /api/media/attach`, `POST /api/media/detach`, and `DELETE /api/media/{name}`.
- **Unified principal lifecycle:** Every active WebSocket (`/api/ws/video`, `/api/ws/control`), WebRTC peer connection (including in-progress negotiation slots), and HID ownership lease registers under one unified `PrincipalId` (`session:<sha256>` or `token:<id>`). Any revocation event—logout, idle/absolute expiry, session eviction, token expiry, `kvmkitctl auth token-revoke` / `session-revoke`, or password/TOTP rotation—executes one atomic teardown path:
  1. Marks the principal revoked so no new requests, WebSocket frames, WebRTC negotiations, or queued HID/switch actions are accepted.
  2. Cancels the principal's cancellation token, actively closing all live WebSocket and WebRTC transports and releasing connection/memory reservations.
  3. Cancels any running paste, BIOS hold, or switch job owned by that principal and runs ownership-aware `hid::Engine` neutral-report release under the global HID coordinator.

### Browser trust boundary, CSRF, and CSP

- **Canonical origin:** The trusted origin for a request is `(listener_scheme, canonical_host)` where `listener_scheme` is `https` (or `http` strictly in loopback `--insecure-http` mode) and `canonical_host` is the normalized HTTP `Host` header (lowercased host, bracketed IPv6 literal preserved, default port `:443`/`:80` normalized). Reverse-proxy headers (`X-Forwarded-Proto`, `X-Forwarded-Host`, `Forwarded`) are never trusted in v1.
- **Uniform browser mutation policy:** Every state-changing HTTP request (`POST`, `PUT`, `PATCH`, `DELETE`) that does not authenticate via `Authorization: Bearer`—including `POST /api/auth/login` and `POST /api/auth/logout`—must present a matching `Origin` header (or `Sec-Fetch-Site: same-origin` only if `Origin` is absent) AND `X-KVMKit-Request: 1`. If both cookie and Bearer credentials are sent, Bearer takes explicit precedence and cookie auth is ignored for that request.
- **WebSocket origin policy:** Cookie-authenticated upgrades (`/api/ws/video`, `/api/ws/control`) must present an `Origin` header matching the canonical origin. Bearer-authenticated upgrades allow an absent `Origin` header and reject any present `Origin` that does not match the canonical origin.
- **Content Security Policy and response headers:** Every HTML/asset/API response sets:
  - `Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; connect-src 'self'; worker-src 'self'; media-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'` (strictly zero external origins; `'self'` permits same-origin `wss:`/`ws:` upgrades without opening scheme-wide external WebSocket targets).
  - `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `Cross-Origin-Opener-Policy: same-origin`.
  - `Cache-Control: no-store` on all `/api/*` responses and `/index.html`.

## TLS, certificates, secret hygiene, and `/metrics`

- **TLS settings:** `rustls` with TLS 1.2 minimum and modern AEAD cipher suites.
- **Strict `0600` private key permissions:** `kvmkitd` validates exact ownership (`uid == effective_uid` on Unix) and exact file mode (`mode & 0o7777 == 0o0600`, regular file, no symlink) on every TLS private key file before loading, rejecting `0700`, group-readable, or world-accessible keys. On NixOS, the `security.acme` / `lego` renewal hook atomically installs a `0600 kvmkit:kvmkit` copy into `/persist/kvmkit/tls/key.pem` before signaling `SIGHUP`.
- **Atomic `SIGHUP` hot-reload:** `rustls::server::ResolvesServerCert` reads an `Arc<CertifiedKey>` via `arc_swap::ArcSwap`. On `SIGHUP`, `kvmkitd` validates file permissions and parses the new certificate chain and private key before swapping atomically; an invalid reload keeps the previous valid certificate active and logs a structured error without dropping open console streams.
- **Self-signed fallback:** If no external certificate is configured and `--insecure-http` is not set, `kvmkitd` generates a persistent ECDSA P-256 self-signed certificate with a `0600` private key under `/persist/kvmkit/state/` (or in-memory ephemeral key in `--mock` mode).
- **Secret-free logs, errors, and diagnostics:** Passwords, TOTP codes/seeds, Bearer tokens, session cookies, TLS private keys, and pasted text are never written to logs, panic/error responses, audit entries, URL query strings, or metrics. Audit entries for `POST /api/hid/paste` record only character count, speed preset, principal ID prefix, and completion/cancellation status.
- **Read-only `/metrics` listener:** Optional separate listener (for example `127.0.0.1:9100` or a firewall-scoped management interface) exposing a fixed allowlist of numeric Prometheus metrics (`kvmkit_hdmi_signal`, `kvmkit_hdmi_width`, `kvmkit_hdmi_height`, `kvmkit_hdmi_fps`, `kvmkit_active_viewers{transport="direct|webrtc"}`, `kvmkit_usb_udc_state`, `kvmkit_hid_write_stalls_total`, `kvmkit_os_slot{slot="a|b"}`, `kvmkit_os_committed`, `kvmkit_verity_errors_total`, `kvmkit_tls_cert_expiry_seconds`, plus host CPU/RAM/temp/net counters). Switch port labels, usernames, client IPs, tokens, and arbitrary error strings are never exported.

## Transport, HID ownership state machine, IPC, and virtual media

### Bounded appliance resources (1 GiB target budget)

- **Hard connection caps:** Max **4** concurrent `/api/ws/video` streams, max **4** concurrent `/api/ws/control` connections, and max **4** concurrent `/api/webrtc/offer` peers (counting in-progress ICE/DTLS negotiations toward the cap), plus per-principal caps of **2** video streams, **2** control WebSockets, and **2** WebRTC peers so reconnecting browsers cannot starve other sessions or stack unbounded connections.
- **Single-port WebRTC ICE-lite:** `str0m` runs in ICE-lite mode with zero STUN/TURN servers, multiplexed over a single configured UDP port (keeping the fail-closed `nftables` surface to 1 TCP + 1 UDP console port). SDP payloads are capped at 64 KiB and negotiation timeouts at 15 s; cancelling a principal or timing out closes the transport and frees the slot immediately.
- **Bounded queues and deadlines:** Each video WebSocket viewer owns a bounded outbound ring (max 2 MiB / 4 access units) that drops stale inter-frames on slow links and resumes at the next IDR keyframe, with a 5 s write deadline. Control WebSocket messages are capped at 64 KiB with a 30 s ping/pong liveness deadline.

### Single HID ownership and recovery state machine (`hid::Engine`)

All HID and USB gadget operations—interactive WebSocket keyboard/mouse events, special keys, paced paste jobs, BIOS POST key-hold jobs, downstream switch hotkey sequences, virtual media attach/detach, USB soft-reconnect, and `kvmkitctl` IPC—serialize through one `hid::Engine` coordinator with an explicit generation and recovery state machine:

- **Ownership generations (`owner_gen: u64`):** Only one active lease (`principal_id`, `conn_id`, `owner_gen`) owns interactive input or a running job at a time. When a second tab, CLI command, or takeover requests ownership, the engine cancels any prior job, increments `owner_gen`, writes a neutral all-zero keyboard + mouse report before granting the new lease, and silently drops any late events or disconnect cleanups carrying `gen < owner_gen`.
- **Explicit neutral-release transitions:** Current-owner browser blur/visibility loss (sent as an explicit `release_all` control message even while the WebSocket stays connected), WebSocket disconnect, principal revocation, job completion or cancellation, switch initiation, and explicit `POST /api/hid/release` all advance `owner_gen`, release the active capture lease, and write a serialized neutral all-zero keyboard + mouse report under the coordinator lock.
- **Mutual exclusion of jobs and gadget changes:** Paste jobs, BIOS POST key-hold jobs, downstream port switches, media attach/detach, and USB soft-reconnect are strictly mutually exclusive; requesting a switch or gadget change while a job is running returns `409 Conflict` until the job finishes or is cancelled.
- **Non-blocking Linux I/O and `PendingNeutral` recovery:** On Linux, `/dev/hidgN` uses raw `O_NONBLOCK` syscalls (`open`/`write`/`poll`) with bounded per-report (250 ms) and cumulative deadlines; `EAGAIN` or `ESHUTDOWN` during host disconnect never spins or wedges the lock. If a neutral release report fails because the USB link is temporarily stalled or disconnected, `hid::Engine` enters `PendingNeutral` state and refuses all new non-release input while retrying a neutral keyboard + mouse report on the next input/release attempt or gadget probe—clearing `PendingNeutral` as soon as a neutral report succeeds (allowing recovery from temporary stalls without requiring physical cable replug). During `SIGTERM`, `kvmkitd` runs a bounded 500 ms best-effort neutral release without promising delivery across physical cable unplug.
- **UDC re-enumeration coordination:** Before unbinding `UDC` for media attach/detach or `/api/usb/reconnect`, `hid::Engine` cancels active jobs, sends a neutral report, closes open `/dev/hidgN` descriptors, performs the configfs change, rebinds `UDC`, and reopens `/dev/hidgN` with a bounded retry deadline (relying on the `udev` ownership rule). On partial media-attach failure, the gadget manager rolls back by unlinking `mass_storage.0` and restoring pure HID (`00/00/00`).

### Local IPC (`/run/kvmkit/control.sock`)

- On Linux, `kvmkitd` receives `/run/kvmkit/control.sock` via systemd socket activation (`SocketUser=root`, `SocketGroup=kvmkit`, `SocketMode=0660`, `DirectoryMode=0750` in root-owned `/run/kvmkit`) and verifies peer identity with `SO_PEERCRED`, accepting only `uid == 0` for administrative commands (`auth reload/revoke`, `switch`, `hid`, `media`, `usb`, `status`). `kvmkitctl` never opens `/dev/hidgN` directly.
- On non-Linux development platforms where `SO_PEERCRED` is unavailable, administrative IPC is disabled by default and enabled only for explicit `--mock` local development with a user-owned socket path (`0600`).

### Read-only virtual media boundary

- **Pure HID default, strictly read-only attach:** `mass_storage.0` remains unlinked from `configs/c.1` until an image is attached. `lun.0/ro` is locked to `1` and owned `root:root`, so attached images are strictly read-only in v1, eliminating cross-host image taint.
- **Strict filesystem confinement and serialized transfers:** Image names are validated as flat filenames ending in `.iso` or `.img` with no path separators; all file opens enforce `O_NOFOLLOW` and regular-file checks (zero symlinks permitted under the media directory). Only **one** upload transfer (`POST /api/media/upload`) may run at a time, enforcing the free-space floor (≥ 1 GiB) against actual streamed bytes, writing to a hidden staging file cleaned up on error/abort, and atomically renaming into place on completion. Replacing or deleting a currently attached image is rejected (`409 Conflict`).
- **No daemon-side URL pull in v1:** Remote URL fetching (`POST /api/media/pull`) is excluded from `kvmkitd` so the daemon requires zero outbound network access or DNS resolution; operators upload through authenticated HTTPS or stage files via SSH.

## Immutable OS and signed update trust chain

### Verified immutable `/nix/store` (`dm-verity`)

- Production images run with an ephemeral `tmpfs` `/`, a read-only EROFS (Zstd, `--hard-dereference`) `/nix/store` protected by an appended `dm-verity` Merkle hash tree (`veritysetup format`), and writable `/persist` (`userdata`) and `/var/lib/kvmkit/media` (`media`) partitions mounted `nosuid,nodev,noexec`.
- The `dm-verity` root hash, salt, data-block count, and hash offset are baked directly inside the boot image's initramfs (never in U-Boot-mutable `bootargs`).
- On GL-RM1PE, the minimal BusyBox + static `veritysetup` + `dmsetup` initramfs maps `/dev/mapper/rootfs-a` (sectors `0..1048576`) and `/dev/mapper/rootfs-b` (sectors `1048576..2097152`) as exact 512 MiB `dm-linear` halves of raw `rootfs`, validates `image + hash_tree <= 512 MiB`, probes both halves in userspace (matching the salted `dm-verity` root hash before opening panic-mode DM so checking the non-matching half never panics), opens the matched half with `veritysetup open --panic-on-corruption --error-as-corruption` (requiring `cryptsetup >= 2.8.0` and Linux `>= 6.12`, paired with kernel `panic=1` and early `&wdt` hardware watchdog), mounts `/nix/store` read-only, and writes root-owned `/run/kvmkit-boot/active-slot` (`a` or `b`) and `/run/kvmkit-boot/verity-roothash` (`0755 root:root` dir, `0644 root:root` files).
- Production initramfs never drops to an interactive emergency shell on verification or mount failure; any verification failure triggers panic/reboot. During a one-shot `recovery` trial boot, U-Boot has already cleared the one-shot register (`0x20130220`) so panic/watchdog automatically falls back to `boot`. Post-commit persistent flash corruption on the committed slot fails closed (halting/rebooting without executing unverified blocks) and requires physical/USB recovery.
- If writable `userdata` (`/persist`) fails clean mount after power loss, early boot runs non-interactive `fsck` (`fsck -p`); if `userdata` remains unmountable, the appliance boots into read-only degraded SSH recovery with ephemeral `/persist` rather than blocking network reachability.

### Signed A/B updates (`rugix-ctrl`)

- `rugix-ctrl` runs in userspace-only mode (`config-partition.disabled = true`, `data-partition.disabled = true`), verifying CMS-signed `.rugixb` bundles (`Ed25519` or `ML-DSA-65`) against X.509 trust roots stored exclusively inside read-only `/etc/rugix/` on the `dm-verity`-protected `/nix/store` (never overlay-overridable from `/persist`).
- **Cryptographic board-ID pinning:** Bundle manifests use board-scoped slot names inside the CMS-signed header (for example `gl-rm1pe-rootfs` and `gl-rm1pe-fit` matching `/etc/rugix/system.toml`) and per-board signing certificates/trust roots in `/etc/rugix/`, preventing cross-board bundle swaps even before any boot-controller hook runs.
- **Anti-downgrade protection:** Every signed bundle carries a monotonic `security_epoch` / version metadata field verified against the minimum floor baked into the verified `/etc/os-release` (and Rugix's `minimum-system` check), rejecting downgrades unless an operator explicitly passes a local SSH override flag (`--allow-downgrade`). Signing leaf certificates are rotated under an offline root CA; revoking a compromised leaf happens via an OS update replacing `/etc/rugix/` trust roots.
- **RTC-less clock floor:** Early boot clamps the system clock forward to at least `OS_BUILD_EPOCH` from the verified read-only rootfs, preventing backward NTP spoofing on an untrusted management LAN from resurrecting expired certificates or replaying TOTP windows. `chrony` is configured for NTS where available; for air-gapped offline updates without NTP, leaf signing certificates set `notBefore` conservatively or operators authenticate updates explicitly with `--bundle-hash`.

### Power-loss safe BCB ordering and crash recovery (GL-RM1PE)

1. **Idempotent boot-time and `pre_install` reconciliation:** `rm1pe-bootctl` derives `get_active` strictly from root-owned `/run/kvmkit-boot/active-slot` (never from mutable `/persist` metadata). On every boot and as a mandatory precondition in `pre_install`, it inspects `misc + 16384` (`0x4000`, 32-byte BCB field):
   - If `boot-recovery\0` is set (meaning a prior commit crashed mid-promotion), it parses the FIT in `recovery`, verifies its internal FIT SHA-256 hash nodes and confirms its embedded `dm-verity` root hash matches `/run/kvmkit-boot/verity-roothash`, completes the `recovery` → `boot` copy over the exact FIT byte extent + `fsync` + SHA-256 readback verification, clears **only** those 32 bytes at `misc + 16384` + `fsync`, and reconciles `/persist` state.
   - Before any new update proceeds, `pre_install` confirms `misc + 16384` is clear and verifies that the FIT currently in `boot` has valid internal FIT SHA-256 hashes and embeds the exact `dm-verity` root hash from `/run/kvmkit-boot/verity-roothash` (preventing a hash cycle and remaining unblocked even if `recovery` holds a prior failed trial FIT).
2. **Inactive rootfs write:** After CMS signature, board-ID, anti-downgrade, and `<= 512 MiB` size checks succeed, `rugix-ctrl` streams the verified EROFS + `dm-verity` image into the inactive `/dev/mapper/rootfs-{a,b}` half (`fsync` + full hash verification). The active half stays mounted read-only.
3. **Trial FIT write:** `rugix-ctrl` writes the new FIT into `recovery` (validating header `< 4 KiB`, `-B 0x200` alignment, internal FIT SHA-256 nodes, and matching `rk-kernel.dtb` in FIT `fdt` and `resource.img`), `fsync`s, and verifies SHA-256 readback.
4. **One-shot trial boot:** `rm1pe-bootctl reboot` triggers `reboot(LINUX_REBOOT_CMD_RESTART2, "recovery")` (one-shot register `0x20130220 = 0x5242c303`). Any kernel panic, `dm-verity` fault, watchdog reset, or power cut returns automatically to `boot`.
5. **Health-gated commit:** Only after `kvmkit-health-commit.service` verifies systemd reachability, active `dm-verity` status, and `kvmkitd` readiness does `rm1pe-bootctl commit` run:
   - Write `boot-recovery\0` (32-byte field) to `misc + 16384`, `fsync`, and read back to confirm.
   - Copy the verified FIT byte extent from `recovery` to `boot`, `fsync`, and read back SHA-256 to confirm exact match with `recovery`.
   - Clear **only** those 32 bytes at `misc + 16384` and `fsync`.
   - Atomically update persistent commit status metadata.
- **No arbitrary `/persist` boot hooks:** `/persist` stores strictly declarative config, root-owned `auth.json` (`0640`), `0600` TLS/SSH private keys, VPN state, runtime TOTP replay counter, and Rugix slot metadata. The OS never executes user scripts from `/persist` at boot.
