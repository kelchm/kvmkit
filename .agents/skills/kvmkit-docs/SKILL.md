---
name: kvmkit-docs
description: >-
  Documentation structure, shipped-truth discipline, code-to-doc citations,
  voice, and public-ready scrub rules for kvmkit. Read before creating or
  editing README.md, ARCHITECTURE.md, docs/internals/, docs/design/, or
  future docs/guide/.
---

# kvmkit documentation standard

Every kind of documentation in this repository has one clear home. Do not mix shipped architecture, pre-implementation design notes, and issue backlogs in the same document.

## Documentation map

| Home | Audience | What belongs there |
|---|---|---|
| `README.md` | Anyone landing on the repo | What `kvmkit` is, what works today, supported boards, how to build and run it, and where things live. |
| `ARCHITECTURE.md` | Contributors and agents | Bird's-eye system map, strict dependency direction, core guarantees, and shared vocabulary. |
| `docs/internals/<area>.md` | Contributors and agents | How a **shipped** subsystem works today, why its key choices were made, deliberate hooks kept in code, and accepted known limits. |
| `docs/design/<topic>.md` | Contributors and agents | Pre-implementation architecture, hardware probe findings, and settled decisions before code ships. Never include build-order checklists or PR tables (those belong in GitHub Issues). |
| Code doc comments | Contributors | Local invariants on packages, interfaces, structs, and Nix modules right beside the implementation. |
| `docs/guide/` *(future)* | Operators | User-facing documentation organized strictly by Diátaxis (`getting-started/`, `how-to/`, `concepts/`, `reference/`). |
| GitHub Issues | Maintainer and contributors | Bugs, hardware bring-up gaps, flaky tests, and grounded upcoming slices (epics with linked sub-issues). |

## Writing `docs/internals/<area>.md`

`docs/internals/` describes **only what is built and running in this repository today**.

Required shape:

1. **Opening paragraph** — What the subsystem owns, where it lives, and what adjacent guides cover. Start directly with `# Title` (no YAML frontmatter).
2. **How it works** — Present tense, describing actual code flows, wire/boot formats, and boundaries. Use small tables or ASCII diagrams where they clarify structure.
3. **Decisions** — Named headings or bold lead-in bullets stating each rule and why it exists in one to three sentences. Never use numbered decision lists.
4. **Later** *(optional, brief)* — Only deliberate architectural hooks already present in the code for future boards or features.
5. **Known limits** *(optional)* — One line per non-blocking limit accepted in review: the behavior and the sequence that reaches it.

Never put `## To do` checklists, milestone tables, date-stamped diaries, review tags (`[plan]`, `[review §…]`), or unbuilt promises into `docs/internals/`.

## Code-to-doc citations

- **Code → doc:** Cite a subsystem guide by path and exact heading title, never by a list number (for example, `docs/internals/boot-rm1pe.md, "BCB ordering"`).
- **Doc → code:** Name key packages, interfaces, Nix modules, and constants in backticks so they stay searchable with `rg`. Avoid linking to line numbers.

## Voice and style

- **Direct technical English, not literary phrasing.** Use literal, scannable engineering nouns for headings (`Boot contract`, `HID locking`, `Verity layout`, `Switch evidence`).
- Plain words, present tense for shipped behavior, one idea at a time. No exclamation marks, superlatives, or marketing hype.
- Do not hard-wrap Markdown prose; keep each paragraph on one source line.
- Update the matching `docs/internals/<area>.md` (and `ARCHITECTURE.md` if boundaries or guarantees change) in the same PR as the code change.

## Public-ready scrub checklist

Before committing any doc, comment, or fixture, verify zero occurrences of:

- Real homelab hostnames, private LAN/tailnet IPs, MAC addresses, or real rack port labels
- Local user paths (`/Users/...`, `/home/...`, `C:\Users\...`) or personal machine names
- Unredacted credentials, tokens, or TLS/SSH private keys
- Verbatim text or code copied from GPL-only userspace or PolyForm/source-available repositories
