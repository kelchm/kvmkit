# HID engine, USB gadget, and switch coordination

`kvmkitd::hid`, `kvmkitd::switch`, and `kvmkitd::media` serialize all keyboard, mouse, USB gadget, virtual media, and external KVM switch operations behind one coordinator (`HidEngine`) so disconnects, tab takeovers, job cancellations, and CLI overrides never leave stuck keys or misreported switch state.

## How it works

### Generation-tracked HID ownership (`HidEngine`)

Every interactive control WebSocket lease, special-key chord, paste job, BIOS POST key-hold job, switch hotkey sequence, media attach/detach, USB soft-reconnect, and `kvmkitctl` command goes through `HidEngine`:

- **Monotonic `owner_gen`.** Calling `acquire_capture` rejects with `Conflict` if an exclusive job is running. Otherwise it advances `owner_gen` and releases the keyboard and relative mouse before granting the lease. If an absolute mouse release is pending, it uses the last coordinates so releasing buttons does not move the pointer. Late input and disconnect cleanup from an older generation leave the new owner undisturbed.
- **Deterministic release transitions:** Browser blur (`ReleaseAll`), WebSocket disconnect, principal revocation (`release_for_principal`), explicit `POST /api/hid/release`, job completion/cancellation, and switch/gadget transitions all advance `owner_gen`, clear held keys/modifiers, and write neutral reports. `shutdown_bounded` runs a bounded 500 ms best-effort neutral release during `SIGTERM`.
- **`PendingNeutral` recovery:** If delivering a neutral report fails due to a temporary USB stall or host disconnect, `HidEngine` sets `pending_neutral = true`. Subsequent non-release input attempts retry neutral keyboard and mouse reports first and remain rejected with `PendingNeutral` until neutral delivery succeeds, allowing recovery from transient stalls without requiring a physical cable replug.
- **Mutually exclusive jobs:** `Paste` (max 16 KiB UTF-8, paced via `ascii_char_to_hid`, never logging text content), `BiosHold` (reasserting 400 ms down / 100 ms up for 1–120 s across target USB re-enumeration), `Switch`, and `UsbReconnect` occupy one exclusive job slot; conflicting requests receive `409 Conflict`.

### Raw nonblocking Linux HID and pure-HID gadget (`linux_hidg`, `linux_gadget`)

On Linux, `LinuxHidSink` opens `/dev/hidg0..2` with `O_WRONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW` and runs raw `libc::write` + `libc::poll` loops inside `spawn_blocking` under bounded per-report (250 ms) and cumulative deadlines. `EAGAIN` timeouts increment `write_stalls_total`; `ESHUTDOWN` / `ENODEV` / `EPIPE` closes the cached descriptor cleanly without spinning.

`LinuxGadgetManager` defaults to pure HID (`00/00/00`) with `mass_storage.0` unlinked. When attaching a validated regular `.iso`/`.img` file, it opens the file with `O_NOFOLLOW | O_NONBLOCK` and passes `/proc/self/fd/<fd>` to `functions/mass_storage.0/lun.0/file` while leaving `lun.0/ro` untouched (locked to `1` and owned `root:root` by the boot-time gadget unit).

Before unbinding `UDC`, `HidEngine` attempts a neutral release and closes the HID handles. If an attach or reconnect fails during rebind, the gadget manager attempts to unlink storage, clear the backing file and restore pure HID. If the local HID nodes fail to reopen after a successful attach or reconnect, the engine also attempts to detach storage.

During a reconnect, detach or rollback, the HID nodes can reopen while the host is still enumerating. The UDC can even show the previous `configured` state. `neutral_after_rebind` retries neutral reports on `HidDisconnected` within the same two-second budget as reopening the nodes. The coordinator holds the USB job throughout. If delivery still fails, input stays blocked pending a successful release and any attached image remains tracked.

### Honest switch state (`SwitchCoordinator`)

`SwitchCoordinator` implements `HidHotkey` switching without pretending port readback exists (`has_readback: false`):

1. Subscribes to `CaptureSource::subscribe_events()` **before** sending hotkeys so short blanking pulses are never missed.
2. Acquires the exclusive `Switch` slot on `HidEngine`, sending the configured prefix + port digit (`LCtrl, LCtrl, <n>` by default) with configurable hold and inter-key pacing.
3. Watches real-time `CaptureEvent` transitions up to `observe_timeout_ms` and reports one honest `SwitchEvidence` value (`video_returned`, `video_detected`, `video_changed`, `no_transition_observed`, or `timeout`) alongside `last_requested_port`.

## Decisions

**Single coordinator for both HID and gadget transitions.** Serializing media attach/detach and USB soft-reconnect through `HidEngine` guarantees active paste/hold jobs are blocked or cancelled and `/dev/hidgN` descriptors are closed and reopened cleanly across UDC re-enumeration.

**Read-only virtual media only in v1.** `MediaManager` enforces `read_only = true`, flat `.iso`/`.img` filenames, zero symlinks (`O_NOFOLLOW`), one upload at a time with a free-space floor (`statvfs`), and `409 Conflict` when attempting to overwrite or delete the attached image.

## Known limits

- A successful HID write queues a report at the USB endpoint. The daemon cannot confirm that the target application consumed it.
- External hotkey KVM switches provide no port readback; when switching to the already-active port, `SwitchCoordinator` reports `no_transition_observed` rather than claiming confirmed port truth.
