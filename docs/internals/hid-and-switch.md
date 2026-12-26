# HID engine, USB gadget, and switch coordination

`kvmkitd::hid`, `kvmkitd::switch`, and `kvmkitd::media` serialize all keyboard, mouse, USB gadget, virtual media, and external KVM switch operations behind one coordinator (`HidEngine`) so disconnects, tab takeovers, job cancellations, and CLI overrides never leave stuck keys or misreported switch state.

## How it works

### Generation-tracked HID ownership (`HidEngine`)

Every interactive control WebSocket lease, special-key chord, paste job, BIOS POST key-hold job, switch hotkey sequence, media attach/detach, USB soft-reconnect, and `kvmkitctl` command goes through `HidEngine`:

- **Monotonic `owner_gen`:** Calling `acquire_capture` rejects with `Conflict` if an exclusive job is running; otherwise it advances `owner_gen`, writes neutral all-zero keyboard, absolute mouse, and relative mouse reports before granting the lease, and returns the new generation. Late keyboard/mouse frames or disconnect cleanups carrying an older generation are ignored without disturbing the new owner.
- **Deterministic release transitions:** Browser blur (`ReleaseAll`), WebSocket disconnect, principal revocation (`release_for_principal`), explicit `POST /api/hid/release`, job completion/cancellation, and switch/gadget transitions all advance `owner_gen`, clear held keys/modifiers, and write neutral reports. `shutdown_bounded` runs a bounded 500 ms best-effort neutral release during `SIGTERM`.
- **`PendingNeutral` recovery:** If delivering a neutral report fails due to a temporary USB stall or host disconnect, `HidEngine` sets `pending_neutral = true`. Subsequent non-release input attempts retry neutral keyboard and mouse reports first and remain rejected with `PendingNeutral` until neutral delivery succeeds, allowing recovery from transient stalls without requiring a physical cable replug.
- **Mutually exclusive jobs:** `Paste` (max 16 KiB UTF-8, paced via `ascii_char_to_hid`, never logging text content), `BiosHold` (reasserting 400 ms down / 100 ms up for 1–120 s across target USB re-enumeration), `Switch`, and `UsbReconnect` occupy one exclusive job slot; conflicting requests receive `409 Conflict`.

### Raw nonblocking Linux HID and pure-HID gadget (`linux_hidg`, `linux_gadget`)

On Linux, `LinuxHidSink` opens `/dev/hidg0..2` with `O_WRONLY | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW` and runs raw `libc::write` + `libc::poll` loops inside `spawn_blocking` under bounded per-report (250 ms) and cumulative deadlines. `EAGAIN` timeouts increment `write_stalls_total`; `ESHUTDOWN` / `ENODEV` / `EPIPE` closes the cached descriptor cleanly without spinning.

`LinuxGadgetManager` defaults to pure HID (`00/00/00`) with `mass_storage.0` unlinked. When attaching a validated regular `.iso`/`.img` file, it opens the file with `O_NOFOLLOW | O_NONBLOCK` and passes `/proc/self/fd/<fd>` to `functions/mass_storage.0/lun.0/file` while leaving `lun.0/ro` untouched (locked to `1` and owned `root:root` by the boot-time gadget unit). Before unbinding `UDC`, `HidEngine` delivers neutral reports and closes `/dev/hidgN` handles; on any partial attach or UDC rebind error, `LinuxGadgetManager` unlinks `mass_storage.0`, clears `lun.0/file`, and rebinds pure HID before `HidEngine` reopens `/dev/hidgN`.

### Honest switch state (`SwitchCoordinator`)

`SwitchCoordinator` implements `HidHotkey` switching without pretending port readback exists (`has_readback: false`):

1. Subscribes to `CaptureSource::subscribe_events()` **before** sending hotkeys so short blanking pulses are never missed.
2. Acquires the exclusive `Switch` slot on `HidEngine`, sending the configured prefix + port digit (`LCtrl, LCtrl, <n>` by default) with configurable hold and inter-key pacing.
3. Watches real-time `CaptureEvent` transitions up to `observe_timeout_ms` and reports one honest `SwitchEvidence` value (`video_returned`, `video_detected`, `video_changed`, `no_transition_observed`, or `timeout`) alongside `last_requested_port`.

## Decisions

**Single coordinator for both HID and gadget transitions.** Serializing media attach/detach and USB soft-reconnect through `HidEngine` guarantees active paste/hold jobs are blocked or cancelled and `/dev/hidgN` descriptors are closed and reopened cleanly across UDC re-enumeration.

**Read-only virtual media only in v1.** `MediaManager` enforces `read_only = true`, flat `.iso`/`.img` filenames, zero symlinks (`O_NOFOLLOW`), one upload at a time with a free-space floor (`statvfs`), and `409 Conflict` when attempting to overwrite or delete the attached image.

## Known limits

- Raw Linux `/dev/hidgN` writes, configfs UDC rebinding, and `udev` node recreation are verified in Linux container tests against synthetic files and FIFOs (`[static]` / container) and remain unverified on physical GL-RM1PE USB OTG hardware (`[hardware]`).
- External hotkey KVM switches provide no port readback; when switching to the already-active port, `SwitchCoordinator` reports `no_transition_observed` rather than claiming confirmed port truth.
