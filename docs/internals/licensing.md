# Licences and clean-room boundaries

The [MIT licence](../../LICENSE) applies by default. [REUSE.toml](../../REUSE.toml) maps files to SPDX licence identifiers. This guide records the licence boundaries and patch credits. The [board guide](boot-rm1pe.md#kernel-device-tree-and-mpp) describes what each patch changes.

## How it works

- **`daemon/`, `web/`, `os/`, `docs/`, `scripts/`** are clean-room MIT code and documentation. Never copy or port code from GPL-only KVM userspace projects or non-OSI/source-available projects into these paths.
- **`platforms/*/patches/**`** contains Linux kernel patches under [`GPL-2.0-only`](../../LICENSES/GPL-2.0-only.txt), including the [Rockchip RV1126B patch series](../../platforms/rockchip-rv1126b/patches/).
- **`boards/*/dts/**`** contains Linux device trees under `GPL-2.0-or-later OR MIT`. The [GL-RM1PE device tree](../../boards/gl-rm1pe/dts/rv1126bp-gl-rm1pe.dts) carries this choice of [GPL-2.0-or-later](../../LICENSES/GPL-2.0-or-later.txt) or [MIT](../../LICENSES/MIT.txt).

## Decisions

**Patch attribution.** The last matching entry in `REUSE.toml` applies to each file. Patch entries override in-file metadata so a notice in a diff hunk cannot be mistaken for a notice on the patch. The directory rule supplies only the licence. Patches 0001, 0002 and 0005 share one entry with the project copyright.

### Upstream kernel patches

The following credits and commit IDs come from the patch headers. Both checked-in patch files declare `GPL-2.0-only`. Each `From:` line identifies an author, recorded in `REUSE.toml` as `SPDX-FileContributor`. Neither patch contains a copyright notice, so `SPDX-FileCopyrightText` uses [`NOASSERTION`](https://spdx.github.io/spdx-spec/v3.0.1/model/Software/Properties/copyrightText/) to leave ownership undetermined.

| Patch | Author | Source |
|---|---|---|
| [0003 · VICAP buffer initialisation](../../platforms/rockchip-rv1126b/patches/0003-media-rkcif-vicap-buffer-init-fix.patch) | Zefa Chen | Cherry-pick from `rockchip-linux/kernel` branch `develop-6.1`, commit `e8f86e38098679bed874f892c7eb822c5e2689cd` |
| [0004 · USB HID GET_REPORT](../../platforms/rockchip-rv1126b/patches/0004-usb-gadget-f_hid-fix-get-report-reply-buffer-on-disable.patch) | Keisuke Tsukuda | Backport of Linux commit `b9fdbe5124cf609d1ba10083a2a68c8266fc643c` (`linux-6.12.y` commit `7bfd01b2299e1fe403042f0038de4e41a16d5831`) to Rockchip `develop-6.12` |

### Adapted third-party files

For adapted code (MIT, Apache 2.0 or BSD) or bundled fonts (SIL Open Font License 1.1), record the source and copyright notices in this guide and link to the full licence text in [`LICENSES/`](../../LICENSES/). Add matching SPDX annotations for the affected files in [`REUSE.toml`](../../REUSE.toml).

## Known limits

- REUSE 6.3.0 accepts both entries in `reuse lint`. Its `reuse spdx` export includes the `SPDX-FileCopyrightText` prefix as literal text before `NOASSERTION` and omits the contributor tags. Use the patch headers or `REUSE.toml` for author credits.
