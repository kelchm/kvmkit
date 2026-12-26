# Licences and clean-room boundaries

`kvmkit` is licensed under the MIT licence (`../LICENSE`) by default, mapped by [`../REUSE.toml`](../REUSE.toml).

## Path boundaries

- **`daemon/`, `web/`, `os/`, `docs/`, `scripts/`:** MIT only. These directories are written clean-room. Never copy or port code from GPL-only KVM userspace projects or non-OSI/source-available projects into these paths.
- **`platforms/*/patches/**`:** Linux kernel patches stay under `GPL-2.0-only` to match upstream Linux, and are added to `REUSE.toml` alongside `LICENSES/GPL-2.0-only.txt` when the first patch lands.
- **`boards/*/dts/**`:** Linux device trees stay under `GPL-2.0-or-later OR MIT` to match upstream Linux DTS conventions, and are added to `REUSE.toml` alongside `LICENSES/GPL-2.0-or-later.txt` when the first DTS lands.

## Adapted third-party files

Any file that adapts code from another permissively licensed project (MIT, Apache 2.0, or BSD) or bundles a font (SIL Open Font License 1.1) must record its source, copyright lines, and licence text here and in `REUSE.toml`.

| File | Adapted from | Licence |
|---|---|---|
| *(none yet)* | | |
