---
name: kvmkit-issues
description: >-
  Rules for deciding when to file a GitHub issue on kvmkit, how to structure
  and label issues, and how to keep the tracker low-noise and durable.
---

# kvmkit issue standard

GitHub Issues are the sole backlog and task tracker for `kvmkit`. Never duplicate task checklists, milestone tables, or PR build orders inside Markdown docs.

## Native GitHub Issue Types

Use one native GitHub Issue Type (`--type` in `gh issue create`) per issue:

- **`Epic`** — Multi-slice product or bring-up capability tracked through linked sub-issues once shaped. Do not invent premature sub-tasks for unshaped epics.
- **`Feature`** — Operator-visible new capability, board support, or feature slice.
- **`Bug`** — Defect, hardware regression, security issue, or flaky test in shipped code.
- **`Task`** — Tooling, CI, documentation, kernel merge maintenance, or bounded research spikes.

Do not recreate redundant kind labels (`bug`, `enhancement`, `epic`, `documentation`).

## Epics and concrete issues

### 1. Epics (`type:Epic`)

An epic body is a **map, never a task list or changelog**. Litmus test: **if merging a PR forces editing the epic body, the body holds the wrong thing.**

- Put goal, MVP outcome boundary, one-line unshaped future scope, irreversible format/layout unit boundaries, and `docs/internals/` or `docs/design/` pointers in the epic body.
- Name epics for the capability, not a single vendor product, unless the epic is specifically a board bring-up port.
- Use GitHub's native Sub-issues panel as the sole checklist.
- Closing an epic once MVP ships and no shaped open children remain is an explicit maintainer decision.

### 2. Concrete issues (`Feature`, `Bug`, `Task`)

Every filed issue must be **durable**, **concrete and reproduced or shaped**, and **public-ready** (zero homelab hostnames, private IPs, local paths, or secrets).

Split a line out of an epic into its own sub-issue when any of these holds:

1. Someone can start it without a design conversation.
2. It describes shipped code that is broken or missing something.
3. It requires an explicit maintainer decision.
4. It needs more than two lines or its own acceptance criteria.

Keep issues low-noise:

- **One issue per shippable outcome** (one PR or stack). Fix under-one-hour defects inline when already editing that area.
- **Auto-close on land:** The final PR of an issue includes `Closes #N`.
- **Rewrite on partial landings:** If a PR lands part of an open concrete issue, rewrite the issue title and body in place to describe only what remains (with at most a one-line *Landed:* note) rather than leaving a hollow shell.
- **Accurate close reasons:** Use `completed` for shipped work, `not planned` for dropped items, and `duplicate` (`--duplicate-of #N`) for folded items.
- **Agent rule:** Never auto-file batches of micro-issues during an audit or active sprint—triage findings with the maintainer first. An agent opens an issue only when explicitly asked, when a PR defers an out-of-scope blocking finding under `kvmkit-review`, or when a serious bricking/security/data-safety finding raised in chat goes unanswered in that turn.

## Issue format

Keep titles short and scannable (~50–65 characters) and descriptions literal and matter-of-fact:

```markdown
## Problem (or Goal)
One short paragraph stating what is broken or what this adds for an operator.

## Current vs. Expected (or Scope)
Concrete behavior today and what done looks like. For an epic, state the MVP outcome boundary and irreversible unit boundaries.

## Pointers
Relevant packages, files, or `docs/internals/` / `docs/design/` sections.
```

## Orthogonal labels

Use only facets that apply (prefer at most two primary areas per issue):

- **Area:** `area:daemon`, `area:web`, `area:os`, `area:kernel`, `area:updater`, `area:ci`
- **Board:** `board:gl-rm1pe` (add `board:<name>` as new hardware targets are added)
- **Qualifiers:** `security`, `hardware-verified`, `flaky-test`
