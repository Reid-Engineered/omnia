# Agent control: plan (reference)

This file is the reference for controlling Omnia from agents and scripts: the
transport-neutral agent service, the Model Context Protocol (MCP) server, the command line
and JSON-lines surfaces, their schemas, semantics, security and tests. The work itself is in
[mcp-roadmap.md](mcp-roadmap.md), which lists tasks that cite the ids defined here.

It extends [canvas-plan.md](canvas-plan.md) and [wiring-plan.md](wiring-plan.md) and does not
replace them. Every `B`, `K`, `G`, `D`, `INV`, `Q` id and every `W`-prefixed id is defined
there and still holds. Section 17 lists the changes this plan makes to other files; task A0.1
applied them.

Written 2026-11-17, against `main` at `f4fd588`. No agent code exists yet.

## How to read this file

| Prefix | Meaning | Section |
| --- | --- | --- |
| `AB` | Budget for the agent surface, a hard requirement | 3 |
| `AK` | Constant every agent crate must agree on | 4 |
| `AD` | Agent decision | 6 |
| `AINV` | Invariant: a rule that must hold in code, each with a test | 7 |
| `ATC` | Scenario with its expected result | 8 |
| `AQ` | Open question for the owner, each with a default | 16 |
| `HA` | Human checkpoint | [mcp-roadmap.md](mcp-roadmap.md) |
| `A0.1`, `A1.1`… | Task | [mcp-roadmap.md](mcp-roadmap.md) |

Status words are the canvas plan's (**DECIDED**, **DEFAULT**, **HYPOTHESIS**), the wiring
plan's **GATED**, and one more:

- **PROPOSED**: written by the plan author. Becomes DECIDED, or is amended, at HA1. Build
  nothing from a PROPOSED entry before HA1. HA1 was held on 2026-11-20 (A0.2). Later
  entries name their own checkpoint (AD15: HA6, signed 2026-12-26); no entry is PROPOSED now.

The Model Context Protocol is named here as an open protocol standard, as Vulkan and Wayland
are named in the canvas plan (AQ8). No other company or product is named.

## 1. Scope

In scope:

- One transport-neutral agent service (`omnia-agent`) that reads, validates, previews,
  applies, undoes, opens and saves documents.
- Adapters for it: an MCP server over stdio, a one-shot JSON command line and a JSON-lines
  session (`omnia-cli`, binary `omnia`).
- Capability discovery, typed schemas, structured errors, approvals for destructive effects,
  idempotency, optimistic concurrency, jobs with progress and cancellation.
- Simulation tools (`sim_erc`, `sim_run`, `sim_results`, `sim_measure`; added in simulation
  `S4.1`, `sim-plan.md` `SD14`, `SQ10`, `XD8`), running document ERC, cancellable `A3` solver
  jobs on `ngspice` or `RIS-C`, paged waveform/operating-point reads, and deterministic
  measurements.
- Later, the same service hosted inside the running app on the document a person is editing.
- A tested contract document for agents (`docs/agent/`).

Out of scope:

- GUI input automation: synthetic clicks, drags, keys or window screenshots (AD9).
- A network transport, until HA3 (section 12.3).
- Product file formats. Agents open RON v5/v4/v3 (and migrated v2) test sheets and save RON v5
  when any live label is global, RON v4 when all labels are local and `ext` is present, or RON v3
  otherwise (`Doc::save`, `Doc::load`, `parts-plan.md` `PK9`, `PD8`, `plugin-plan.md` `EK7`,
  `EQ3`), with no compatibility promise (AQ12).
- Anything that edits plans, roadmaps or measurements, runs gates or answers a human
  checkpoint (AD10).

## 2. Repository facts this plan rests on

Checked at `f4fd588`.

| Fact | Where | Consequence |
| --- | --- | --- |
| `Doc::apply`, `undo` and `redo` are the only public mutators; fields and raw inserts are `pub(crate)` | `crates/omnia-doc/src/doc.rs` | A separate crate cannot bypass `Doc::apply`. INV4 holds for the agent surface by construction. |
| `apply` is transactional; a failing `Batch` rolls back and truncates the slots it reserved | `crates/omnia-doc/src/command.rs` (`apply_batch`) | Atomic multi-operation edits already exist. No second transaction system. |
| `Doc::revision()` advances by 1 on every committed apply, undo or redo; a validated no-op keeps it (D8) | `command.rs` (`apply_command`), `undo.rs` | The revision is the concurrency token. |
| Fresh ids are allocated deterministically: arena append, geometry order for splits (D2) | `arena.rs`, `route.rs` | A full copy of a document allocates the same ids as the original. |
| `Change` reports exact membership deltas (`added`, `removed`) and surviving item field edits (`edited_parts`, `modified_wires`, `modified_labels`; CINV12, C1.1) | `command.rs` (`Change` docs), `tests/net_delta.rs` | A diff is built directly from `Change`'s membership and CINV12 edit lists without querying `dirty` over unchanged neighbours. |
| `Doc` derives only `Debug` and `Default`: no `Clone`, no fork, no `DocSnapshot` | `doc.rs` | Missing prerequisite for preview and for D8 background jobs: task A1.1. |
| The code's `Command` has `Move { items, delta }` and `Delete(Vec<ItemId>)`; no `follow`, `with_wires`, `DragSegment` or `Paste` | `command.rs` | The canvas plan section 9 sketch is ahead of the code. Schema v1 follows the code; fields are added as W2.2, W3.2, W3.5 and T7.1 merge. Updated at A1.3 (2026-11-21): `follow`, `with_wires` and `DragSegment` are now in the code; schema v1 still has exactly the section 9.2 operations, `invert_follow` and `with_wires` arrive with A2.2 and A2.3, and no task yet exposes `DragSegment`. Updated at A2.2 (2026-11-30): `invert_follow` is now on `move` and `reorient`; `with_wires` arrives with A2.3. Updated at A2.3 (2026-11-30): `with_wires` is now on `delete`. |
| No public type derives serde; only the private RON records in `io.rs` do | `io.rs` | The wire schema is a separate DTO layer. Internal types do not become a public contract. |
| `PlacePart` needs the caller's `local_pins` and `local_bounds` | `command.rs` | A shared helper in `omnia-symbols` builds it from a symbol (A1.2). |
| `render_to_image` exists on Windows only (G12) | AGENTS.md | Visual checks for agents use an SVG render, not a GPU screenshot (A2.4). |
| T2.8 (`blocked`) lists `crates/omnia-doc/` as owned | canvas-roadmap.md | A1.1 needs the owner's confirmation at HA1 that a disjoint doc task may proceed. |

## 3. Budgets

Measured on the reference machine under canvas plan section 2.1. All canvas and wiring
budgets still apply; these are added. AB1 to AB3 are chosen figures, not derived ones.

| ID | Budget | Measured by |
| --- | --- | --- |
| AB1 | `inspect` with `include: ["summary"]` on `10k`: p99 < 5 ms | `crates/omnia-bench/benches/agent.rs` |
| AB2 | `preview` of a `Move` of 100 parts on `10k`, fork included: p99 < 25 ms; peak extra memory recorded against B9 | same bench |
| AB3 | App mode: with an agent applying one batch per second, B3, B5 and B9 still hold on `1k` | `bench run --sheet 1k --script pan --agent-load` (A4.5) |

## 4. Constants

| ID | Constant | Value |
| --- | --- | --- |
| AK1 | Protocol revisions | Pinned at A0.2 (2026-11-20) from the published specification's versioning page, which names 2026-07-28 as current: **2026-07-28**, **2025-11-25** and **2025-06-18**, newest first. 2025-06-18 is the minimum: the first revision with structured tool output and `outputSchema`. 2026-07-28 is stateless; the two older ones are handshake revisions. The server speaks both eras (section 10.5). |
| AK2 | Request size; file size on open | 8 MiB each |
| AK3 | Operations per request | 4,096 |
| AK4 | Page size | 500 by default, 5,000 at most |
| AK5 | Idempotency cache | 256 entries per session, in memory |
| AK6 | Open documents per session | 8 |
| AK7 | Schema version | `omnia.agent/1`. Adding an optional field or a new operation is a minor change; removing or changing one is a major change and a new version string. |
| AK9 | Activity log (HA6, 2026-12-26) | 200 entries per app run, oldest dropped first, in memory; a client name is at most 64 characters |
| AK8 | Units | Points are `[x, y]` integer nanometres (K1). Ids are 0-based. Capabilities report `grid_nm` (K2 grid) and `pin_lattice_nm` (K2 lattice). |

## 5. Architecture

```
   MCP client (stdio)       shell / scripts          later: app UI, HTTP
        |                        |                          |
  +-----v------------------------v--------------------------v-----+
  | omnia-cli (binary `omnia`): transports only                   |
  |   mcp.rs    JSON-RPC 2.0 over stdio <-> Request/Response      |
  |   call.rs   one request in, one response out                  |
  |   jsonl.rs  long-lived JSON-lines session                     |
  +---------------------------+-----------------------------------+
                              | omnia_agent::{Request, Response}
  +---------------------------v-----------------------------------+
  | omnia-agent (library; no GPUI, no async runtime)              |
  |  schema/   typed DTOs, version AK7, error codes               |
  |  catalog   capability discovery = the dispatch table          |
  |  service   sessions, documents, revisions, idempotency        |
  |  ops       DTO operation -> omnia_doc::Command, 1:1           |
  |  preview   Doc::fork() + Doc::apply()  (the commit's code)    |
  |  diff      before/after from Change edit lists, public APIs only|
  |  read      summaries, paging, query modes, canonical nets     |
  |  approval  tiers, effect digests, grants                      |
  |  files     roots, staged writes                               |
  |  jobs      step-driven jobs, cancel token, progress sink      |
  |  DocHost   headless store | app adapter (A4)                  |
  +------+---------------+------------------+---------------------+
         |               |                  |
     omnia-doc      omnia-symbols       omnia-theme (SVG colours, A2.4)
     (+ fork)       (+ place helper)
```

Data flows one way, as on the canvas: a request becomes at most one `Command`; `Doc::apply`
returns a `Change`; the response reports it. In app mode the same `Change` invalidates the
canvas through the path a tool commit uses (D7).

### Crate ownership

| Crate | Owns | Must not |
| --- | --- | --- |
| `omnia-doc` (doc lane) | `Doc::fork()` only (A1.1) | Gain DTOs, serde on public types for agents, agent concepts or any UI dependency (INV12) |
| `omnia-symbols` (assets lane) | `SymbolLibrary::place_command`, shared by the canvas place tool (T5.3) and the agent (A1.2) | Depend on GPUI |
| `omnia-agent` (agent lane, new) | Schema, errors, catalog, service, preview, diff, read projections, approvals, file roots, jobs, the `DocHost` trait | Depend on GPUI or an async runtime; call anything not public in `omnia-doc`; keep its own command or undo system |
| `omnia-cli` (agent lane, new) | The `omnia` binary: `mcp`, `call`, `serve`, `schema`, `capabilities` | Hold domain logic |
| `omnia-app` (canvas lane, A4 only) | `AppDocHost` over `Entity<Doc>`, the approval dialog, the local IPC listener | Run agent edits during a gesture (INV5); expose input injection |
| `omnia-canvas` (A4 only) | Ghosts of a pending agent preview in `OverlayView` (D7), colours from tokens (INV6) | Contain agent protocol code |
| `omnia-bench` | `benches/agent.rs`, the `--agent-load` script option (A1.10, A4.5) | Widen visibility to measure something |

## 6. Decisions

All DECIDED at HA1 on 2026-11-20. The owner delegated HA1 to the agent on that date: every
AD below was kept as written, except where an amendment names its date.

### AD1 One service, many transports. DECIDED

- `AgentService` in `omnia-agent` handles every request. MCP, the one-shot command line and
  JSON-lines are adapters in `omnia-cli` that only parse and print.
- A request has the same meaning and gets the same response bytes through every adapter. The
  MCP `structuredContent` of a tool result is that response.
- The service is synchronous and has no async runtime. Each transport owns its I/O; the host
  drives jobs (section 11).

### AD2 Commands are the only way to edit. DECIDED

- Agent edits are `omnia_doc::Command`s applied through `Doc::apply`, `undo` and `redo`.
- Edit operations map one to one onto `Command` variants (section 9.2). A request with more
  than one operation becomes one `Command::Batch`.
- There is no agent-specific command, transaction or undo system.
- Operations in one batch reference existing ids and points, never ids created earlier in the
  same batch: predicting them would duplicate the arena's allocation. Wiring is positional
  (D2), so an end placed at a pin's point connects to it. An agent that needs new ids previews
  first and reads the predicted ids.

### AD3 Preview runs the commit's code. DECIDED

- `preview` forks the document (`Doc::fork`, A1.1) and calls `Doc::apply` on the fork, then
  diffs the two documents from `Change`'s membership (`added`, `removed`) and `CINV12` edit
  lists (`edited_parts`, `modified_wires`, `modified_labels`).
- `fork` copies every reserved arena slot and the revision via internal copy-on-write storage
  (`Arc`-shared pages, spatial cells, and point-map shards), so a commit at the same revision
  allocates the same ids and returns equivalent change data with the preview fork's lineage
  (AINV2, CD18). `Change::same_effect` compares every field except lineage, while full
  equality includes lineage. Single-owner mutations
  (`strong_count == 1`) stay allocation-free on warm paths (INV7); forks live off the paint
  path and are dropped before live commits.
- The live document is never touched by a preview: preview takes `&Doc` (AINV3).
- Rejected: applying to the live document and rolling back (it mutates the document the user
  is looking at and needs `&mut`); a separate pure planner per command (a parallel system
  that can drift from `apply`). The canvas keeps its own fast previews, such as `plan_follow`,
  which `apply` also calls (WINV5).

### AD4 Optimistic concurrency on the revision. DECIDED

- Every mutating request carries `expected_revision`. A mismatch with `Doc::revision()` is
  refused with `stale_revision` and changes nothing.
- Every response carries `revision`. There are no locks and no leases.
- Requests to one document are handled one at a time on the thread that owns it (D8).

### AD5 One request, one undo step. DECIDED

- A request applies one `Command`, which is atomic and is one undo step.
- There is one history per document. In app mode agent commits are ordinary undo steps that
  the person can undo.

### AD6 Structured errors. DECIDED

- Every failure has a stable snake_case `code`, a `message`, `retryable`, typed `details` and
  an optional `hint` (section 9.4).
- `CommandError` maps to codes through an exhaustive `match` with no wildcard arm, so a new
  variant fails to compile until it has a code (AINV10).

### AD7 Approval tiers in the service. DECIDED

Enforced in `omnia-agent`, not in any user interface, so every surface meets the same guard.

| Tier | Effect | Headless (AQ4 default) | App mode (AQ7 default) |
| --- | --- | --- | --- |
| 0 | Read, validate, preview, open inside roots; `sim_erc`, `sim_results`, `sim_measure`; `sim_run` (read-only + bounded worker process execution under `SK11`/`SK12`: spawns `omnia-ngspice-worker` when `engine = "ngspice"`, runs `RIS-C` in-process when `engine = "risc"`, mutates no document; `sim-plan.md` `SD14`, `SQ10`) | Allowed | Allowed |
| 1 | Undoable document edit | Allowed | The person approves the preview. The grant is bound to `preview_id` and the revision, is used once and expires on any revision change. |
| 2 | Write a new file inside roots | Allowed | The person approves |
| 3 | Irreversible: overwrite a file, discard unsaved changes | Refused with `approval_required` and an `effect_digest`; the retry must echo that digest. The tool is annotated destructive so the client asks its user. | The person approves in the app. The agent cannot approve itself. |

### AD8 Determinism. DECIDED

- Arrays in responses are sorted: items by kind then id; `Change.added` and `removed` sorted,
  although `Doc` treats them as unordered sets.
- Nets are keyed canonically: lowest pin `(part id, pin index)`, else lowest wire id, else
  lowest label id. Raw `NetId`s are never exposed; a `NetId` is valid only until the next edit.
  A net's members are sorted, and nets are listed in key order: pin keys by `(part, pin)`, then
  wire keys, then label keys (A1.4).
- DTOs contain no hash maps; field order is fixed by struct order. Non-simulation payloads
  contain no floats. Exclusively for `sim.*` payloads (`sim_erc`, `sim_run`, `sim_results`,
  `sim_measure`; `S4.1`, `sim-plan.md` `SD14`, `XD8`), finite IEEE-754 JSON numbers are
  permitted (`FiniteNum`): `NaN`/`Inf` and non-finite overflow are rejected with a typed error
  (`invalid_request`), `-0.0` is normalised to `0.0`, and values are emitted in canonical
  shortest round-trip decimal representation (with exact IEEE-754 decimal round-trip parsing) so
  `AINV5` byte-identical JSON still holds.
- The same document and request give byte-identical JSON (AINV5).

### AD9 No GUI input automation. DECIDED

No tool clicks, drags, types into or screenshots the window. Agents edit through commands.
Visual checks use the SVG render (A2.4).

### AD10 The agent surface never touches the project process. DECIDED

No tool reads or writes plans, roadmaps or `docs/measurements`, runs a gate campaign, answers
an `H*`, `HW*` or `HA*` checkpoint, or marks a budget met. Human checkpoints stay explicit.

### AD11 Parts are placed by symbol name. DECIDED

`place_part` names a symbol (`Resistor-IEEE-Standard`). Pins and bounds come from
`SymbolLibrary::place_command` (A1.2). The agent-lane adoption of `omnia-parts` uses
`Catalog::place_symbol` to embed the symbol's default definition (`PD11`). See
[parts-plan.md](parts-plan.md) section 14 for the atomic placement and primary-value edit.

### AD12 Units and ids. DECIDED

- Points are integer nanometres (AK8). Schematic and all non-simulation schemas never contain
  floats. Under the `S4.1` `sim.*`-scoped amendment (`sim-plan.md` `SD14`, `XD8`), only `sim.*`
  payloads allow finite IEEE-754 numbers (`FiniteNum`); document parameters keep the parts
  plan's text-plus-value encoding and every other payload keeps `AD12` integer-only parsing.
  `sim.*` payloads identify nets by `NetKey` or net names and parts by `PartRef` (`XD4`); solver
  `NodeId`s never appear.
- Ids are typed strings, 0-based like the arenas: `part:3`, `wire:7`, `label:2` (AQ5).
- Orientations are named after the `Orient` constants in `geom.rs`: `identity`, `rot_90`,
  `rot_180`, `rot_270`, `flip_x`, `flip_x_rot_90`, `flip_y`, `flip_x_rot_270`.

### AD13 Headless first, app-hosted later. DECIDED

Milestones A1 to A3 run headless on files. A4 hosts the same service in the app through a
`DocHost` adapter over `Entity<Doc>`. Nothing in A1 to A3 depends on GPUI.

### AD14 Document text is untrusted data. DECIDED

Designators, values and label text are returned only inside typed fields, never spliced into
tool descriptions, prompts or messages. Tool and prompt descriptions are static strings in
the binary.

### AD15 Edit approvals can sit beside the sheet. DECIDED (HA6, 2026-12-26)

While the Agent dock (ui-plan.md UD25) is on screen, a Tier 1 request is approved in the dock and
does not block the window. Everything else keeps the modal dialog. This amends items 2 and 3 of
the `HA4` sign-off (11.6.6); AD7's tiers, one-shot grants and pre-commit checks do not change.
Section 11.6.7 has the rules. 11.6.4 describes the app until A6.3 builds them.

## 7. Invariants

Each has a test; the roadmap task that adds it is in brackets.

| ID | Rule |
| --- | --- |
| AINV1 | Agent edits reach a document only through `Doc::apply`, `undo` and `redo`. `omnia-agent` calls no other mutator. [A1.5] |
| AINV2 | Preview equals commit: for a document at revision `r` and a request, the preview's `Change` (ids, dirty, nets_changed) and after-state equal what `apply` at `r` returns and leaves (`content_eq`). [A1.5] |
| AINV3 | Read, validate and preview leave the document `==` (persistent equality: revision and every reserved slot), with the same undo and redo results afterwards. [A1.5] |
| AINV4 | A refused request leaves the document `==` (extends WINV4). [A1.5] |
| AINV5 | The same document and request give byte-identical responses, also when the document is rebuilt with items inserted in another order (up to the id mapping) and when JSON object keys arrive in another order. [A1.4, A1.5] |
| AINV6 | No mutation happens without an `expected_revision` equal to the current revision. [A1.5] |
| AINV7 | Replaying an idempotency key with the same request returns identical bytes and applies at most once. [A1.5] |
| AINV8 | `omnia-agent` and `omnia-cli` do not depend on GPUI (extends INV12). [A1.3] |
| AINV9 | No tier 3 effect happens without a matching approval. [A1.6] |
| AINV10 | The map from `CommandError` to error code is exhaustive and gives each variant its own code. [A1.3] |
| AINV11 | The capability catalog equals the dispatch table, and the committed JSON Schemas equal the generated ones. [A1.3, A1.8] |
| AINV12 | No file outside the configured roots is read or written. [A1.6] |
| AINV13 | In app mode the revision does not change while a gesture is in progress (extends INV5). [A4.2] |

Approved with AD15 and 11.6.8 at HA6; each is in force once its task lands:

| ID | Rule |
| --- | --- |
| AINV14 | One press approves at most the one request that was on screen when the press began. A request that appears during or after the press needs a new press. [A6.3] |
| AINV15 | The activity log never leaves memory, holds at most AK9 entries, and changes no document, response or approval outcome. [A6.1] |
| AINV16 | For `apply` and `apply_job`, every part, wire and label the edit changes is marked on the sheet, **and** every changed designator, value, label text or parameter is given as old → new in the request or counted as left out. `undo` and `redo` still open without a preview (11.6.4). [A6.6] |

## 8. Scenarios

Each is a test with the required result. Transcript scenarios are exact request and response
files under `crates/omnia-cli/tests/transcripts/`.

| ID | Setup and action | Expected result |
| --- | --- | --- |
| ATC-read-01 | Open a generated `100` sheet; `inspect` summary | Counts equal `Doc::parts`, `wires` and `labels`; revision equals the file's |
| ATC-net-01 | Two wires crossing at their interiors | Two nets (INV2) |
| ATC-edit-01 | Place two resistors, preview a wire between their pins, apply with the `preview_id`, then undo | Apply returns the previewed `Change`; one net joins the two pins; undo gives `content_eq` with the original |
| ATC-edit-02 | Apply with an old `expected_revision` | `stale_revision {expected, actual}`; document `==` |
| ATC-edit-03 | Apply twice with the same idempotency key | Second response byte-identical; revision advanced once |
| ATC-edit-04 | Batch whose third operation names a missing item | `missing_item`; document `==`; no undo step |
| ATC-edit-05 | Apply with a `preview_id` from different operations | `preview_mismatch`; document `==` |
| ATC-edit-06 | The person's edit lands between the agent's apply and its undo | Agent undo refused with `stale_revision`; the person's edit stays |
| ATC-save-01 | Save over an existing file without, then with, the echoed digest | `approval_required`, then saved; a failed write keeps the old file |
| ATC-path-01 | Open `../x.ron`, an absolute path outside roots, and a symlink out of a root | `path_outside_root` each time; nothing read |
| ATC-mcp-01 | Handshake, `tools/list`, then the ATC-edit-01 loop over MCP | Exact transcript |
| ATC-mcp-02 | A malformed JSON-RPC message; a tool call that fails in the domain | JSON-RPC error; tool result with `isError` and the structured error |

Approved with AD15 and 11.6.8 at HA6; each is in force once its task lands:

| ID | Setup and action | Expected result |
| --- | --- | --- |
| ATC-panel-01 | Agent dock open; an agent submits an edit; the person pans and zooms, then approves | No dialog; ghosts stay through the pan and zoom; one `Change`, one undo step, as with the dialog |
| ATC-panel-02 | The person edits the target sheet while a request is waiting | The request ends with `stale_revision`; ghosts clear; the log says the sheet changed; the person's edit stays |
| ATC-panel-03 | Two requests waiting; the person double-clicks Approve | The first is applied; the second is shown and still waiting (AINV14) |
| ATC-panel-04 | Turn auto-approve on with a request waiting, then off after the next edit | The waiting request still needs an answer; the next edit applies without one; the one after asks again |
| ATC-panel-05 | Close the dock with a request waiting; reopen it | Ghosts clear and the badge shows 1; nothing is approved or refused; reopening shows the request and its ghosts |
| ATC-panel-06 | Press Disconnect with a request and a job running | Both end cancelled by the system; the bridge exits saying the person disconnected it; open tabs stay open |
| ATC-panel-07 | Hold Approve on session A's `ap-1`; A disconnects and session B's `ap-1` takes its place; release. Repeat with two identical waiting requests of one session | Nothing is approved; the request now on screen still waits (AINV14) |
| ATC-panel-08 | Park a request, then in turn: cancel it, disconnect, close its design, edit its design, turn the checkbox on, widen the window | The first four end it at once and release the queue; the checkbox leaves it waiting; widening shows it with its ghosts |
| ATC-panel-09 | The person edits; an agent's no-op edit succeeds; an agent undoes and redoes; a keyed request is replayed | None of those entries offers Undo; the person's edit cannot be undone from the log |
| ATC-diff-01 | An edit adds two named parts, moves one, changes two values and removes an instrument with its wires | Each is marked by its own kind; added parts show name and value; both values read old → new on the sheet and in the request |
| ATC-diff-02 | Change one value with the values layer hidden, then zoomed out past the `K9` text limit | The part keeps its outline; no tag is drawn; the request still says old → new |
| ATC-diff-03 | Reject the edit of ATC-diff-01 | The sheet is as it was; `SheetView` paints 0 times (INV11) |
| ATC-diff-04 | C2 is selected when a request that changes R2 arrives; the person rejects it | Only R2 is outlined while it waits; C2 stays selected in the Toolbox and Inspector; its outline returns on reject; `SheetView` paints 0 times |
| ATC-diff-05 | As ATC-diff-04 with the dock open, but the person clicks C2 while the request waits | C2's outline returns at once, the preview stays, and the request still waits |
| ATC-diff-06 | At 960x600 with the dock open and C2's outline hidden, press Delete; repeat with Cut and Rotate | The status bar says "C2 selected" before each press; the command acts on C2; the request ends with `stale_revision`; one Undo restores C2 |

## 9. Schemas

### 9.1 Envelope

Every response:

```json
{ "schema": "omnia.agent/1", "doc_id": "d1", "revision": 13, "result": { }, "warnings": [] }
```

On failure `result` is replaced by `error` (9.4). Requests through `omnia call` and `omnia
serve` are `{"op": "<operation>", "params": { }, "idempotency_key": "..."}`; JSON-lines adds
an `"id"` that the response echoes. All objects reject unknown fields.

Decoding rules, fixed at A1.3 (2026-11-21; amended by its three review rounds the same day):

- Two wire forms, one meaning. The envelope above is what `omnia call` and `omnia serve` read;
  `params` is always present (`{}` for `capabilities` and `new`). Over MCP a tool's
  `arguments` are the params object itself, with `idempotency_key` beside the params fields on
  the operations section 11.2 names (schema `<op>.arguments`). Both decode to the same request.
  `idempotency_key` anywhere else is a `schema_violation`.
- Order of checks, the same for both forms: raw input over AK2 is `limit_exceeded`; malformed
  JSON, a duplicate object key, or a number that is not a 64-bit integer written without
  fraction or exponent is `invalid_request` (`-0` is read as `0`); in the envelope, a missing
  `op` or `params` or a non-string `op` is `schema_violation`; an operation the catalog does
  not list is `unknown_operation`; over AK3 or AK4 is `limit_exceeded`; an `idempotency_key`
  on an operation that takes none is `schema_violation` at `/idempotency_key` ("unknown
  field"), also on `request_status`, whose own params field of that name an envelope key never
  fills; then the params, with any `idempotency_key` placed beside the params fields, are
  validated against `<op>.arguments` and any mismatch is `schema_violation {path}`; then the
  DTOs are decoded; last, AK2 on the canonical forms (below). In the envelope, an unknown field,
  and an `idempotency_key` written inside the params of an operation whose params have no such
  field (`/params/idempotency_key`), are ordered among the params fields by name; a fault on the
  params object itself comes first, and the envelope's field wins a tie.
- AK2 bounds the raw input and both canonical forms. A request is accepted, by either decoder
  or by `Request::new`, only if `Request::to_json` and `Request::to_arguments` are both at most
  8 MiB, so whatever is accepted or built can be sent in either form. The value reported is the
  larger form's size; the envelope is always the larger. MCP arguments whose canonical
  encoding is exactly 8 MiB are therefore refused, because the envelope they imply is longer;
  raw input padded with whitespace to 8 MiB is still accepted when both canonical forms fit.
- A refusal of well-formed JSON (a duplicate key, a number's spelling) has no position in its
  message, so both forms report it alike. Malformed JSON keeps the parser's line and column,
  which refer to the raw input.
- The two forms give the same error code, details and message for the same fault; the JSON
  Pointer differs only by the envelope's `/params`. Messages do not repeat the path. A
  property test decodes mutated inputs through both forms and compares the errors.
- The decoder refuses everything the published schema refuses (nulls for optional fields,
  arrays in place of objects, out-of-range ids and numbers). Beyond the schema it checks only:
  the request size, duplicate keys, the integer spelling of numbers, and that bounds have
  `min <= max` on both axes. Property tests mutate valid requests and responses and check
  that the decoder and the published schema agree on every result but these.
- `path` is a JSON Pointer to the first failure, found by visiting object keys in byte order;
  when no alternative of a union matches, the failure with the most pointer segments is
  reported, the first on a tie. The same request with its keys in another order gets the same
  error bytes (AINV5).
- What the API can build, it can read back. `Request`, `Response` and the stored response of
  `request_status` have private fields and checked constructors (`Request::new`,
  `Response::new`, `StoredResponse::new`), and `Bounds` holds only a valid rectangle, so every
  value serializes to a document its own decoder accepts. Property tests build values from
  parts that may break the rules and check that whatever is accepted decodes back to itself.
- A successful response whose result belongs to a document (`new`, `open`, `close`,
  `inspect`, `query`, `nets`, `validate`, `preview`, `apply`, `apply_job`, `undo`, `redo`, `save`,
  `route`, `snap`, `hit`, `render_svg`, `sim_erc`, `sim_run`, `sim_results`, `sim_measure`) carries
  `doc_id` and `revision`, which a client needs for AD4; the schema requires them and
  `Response::new` refuses a result without them. Audited at the same time: no other result has
  a field a client must have that the schema leaves optional (`path` is absent for a new
  document, `next_cursor` on the last page, `dirty` for a no-op, and `inspect` returns only
  what `include` names).
- An absent optional field is omitted from responses, never `null`. Document ids are `d<n>` and
  job ids `j<n>`, in the canonical decimal of AD12's item ids; ids fit `u32` (items) or `u64`
  (documents, jobs).

JSON-lines and the command line, as built at A1.7 (2026-11-23, `crates/omnia-cli`):

- `omnia serve` reads one envelope per line (`\n` or `\r\n`; a final line may lack its end)
  and writes one response per line, flushed after each. Only a consumed `\r\n` drops its
  `\r`: a `\r` at the end of the input with no `\n` after it is part of the last line, as it is
  of `omnia call -`'s input. Lines that are empty or only JSON
  whitespace are skipped. One stream is one session (11.1); a bad line is answered and the
  session goes on.
- The `"id"` is a string or a 64-bit integer. A line is decoded in `Request::from_slice`'s
  order: AK2 on the raw line (its length without the line end), `parse_strict`, then the `id`
  is lifted off the object and the rest goes to `Request::from_envelope_value`, so duplicate
  keys (a second `id` included) are still refused. Any other `id` is `schema_violation` at
  `/id`. The response line is the response with `"id"` written as its first field; a line that
  is over AK2, does not parse, or has a refused `id` is answered without one. A line without
  an `id` is answered with exactly the bytes `omnia call` prints for the same bytes (AD1).
- `omnia call` takes the envelope as one argument, or `-` to read all of standard input, and
  answers it on a session that ends with the call. A request that does not decode is answered
  with its refusal on stdout and exit 1, like any tool error.
- AK2 is enforced while reading: at most one byte past AK2 of a line or of standard input is
  kept, and the refusal reports the full length.

### 9.2 Edit operations

| Operation | Params | `Command` |
| --- | --- | --- |
| `place_part` | `symbol`, `at`, `orient`, `designator`, `value` | `PlacePart` via `place_command`; after parts catalog adoption, `Catalog::place_symbol(symbol, at, orient, designator, Some(value))`, which builds one `PlacePart` carrying the primary-value override (AD11; parts §14) |
| `add_wires` | `wires: [[a, b], …]` | `AddWires` (split and merge inside `apply`, T6.1) |
| `add_label` | `at`, `text` | `AddLabel` |
| `move` | `items`, `delta`, `invert_follow?` (A2.2) | `Move` |
| `reorient` | `items`, `pivot`, `by`, `invert_follow?` (A2.2) | `Reorient` |
| `delete` | `items`, `with_wires?` (A2.3) | `Delete` |
| `set_text` | `item`, `field` (`designator`, `value`, `label`), `text` | `SetText` |

Manual part label placement (`Command::SetPartLabelOffset`, canvas-plan.md K15) is user-only for now: no agent operation or request field exposes it, so agents cannot move or reset a designator or value label. An agent that reorients or pastes a part still turns or carries the stored offsets, because those are part of the part's state. A tool for it is a later schema addition.

Future minor schema additions once `omnia-doc` lands `parts-plan.md` `PD8` (`P2.2`): `set_param`,
`list_parts` and `update_part_def`. `set_param` and `update_part_def` are edit operations: they
use the existing preview/apply edit path, and their effects appear in change deltas like any
other edit (cross-plan decision XD8, 2026-11-23). `list_parts` is a read operation: it reads the
document's definitions and the catalog, changes nothing, and has no preview or apply step.

Added at context C0.2 (HC1, 2026-11-23), both minor changes under AK7 (context-plan.md CK12):
the read operation `context {doc_id, views, budget?, format?}`, available from context C2.1,
answers the views of context-plan.md section 9 against one revision in one call (CD9); and,
from context C2.2, `preview` and `apply` take an optional request field
`circuit: {format?, budget?}`. When the field is absent, request and response bytes are exactly
as before.

`invert_follow` (optional boolean, default `false`) means exactly what holding Alt at commit means
(WK3), applied to the session's `WiringPrefs` (WK10).

`with_wires` on `delete` (optional boolean, default `false` per WQ4) removes runs from selected
parts' pins to their far anchors (`WD10`), leaving wires beyond a junction to merge locally.

### 9.3 Results of edits

`preview` and `apply` return the result below. With the optional `circuit` request field
(9.2, context-plan.md CD14) the result also carries `circuit`: the `since` view for exactly
that edit, byte-identical between a preview and its matching apply at the same format and
budget, and part of the stored idempotent replay (AINV2, AINV7). Otherwise they return:

```json
{
  "preview_id": "pv-5f0c1d2e3a4b5c6d",
  "base_revision": 12,
  "change": { "revision": 13, "dirty": {"min": [0, 0], "max": [10160000, 5080000]},
              "added": ["wire:41", "wire:42"], "removed": ["wire:7"], "nets_changed": true },
  "diff": {
    "added":    [{"id": "wire:41", "wire": {"a": [0, 0], "b": [5080000, 0]}}],
    "removed":  [{"id": "wire:7",  "wire": {"a": [0, 0], "b": [10160000, 0]}}],
    "modified": [{"id": "part:3", "before": {"at": [0, 0], "orient": "identity"},
                                  "after":  {"at": [2540000, 0], "orient": "identity"}}],
    "truncated": false
  }
}
```

`apply` returns the same shape without `preview_id` and `base_revision`. The diff is paged by
AK4; `truncated` says so.

As built at A1.3: `before` and `after` of a modified item carry all of its fields (a part's
`symbol`, `at`, `orient`, `designator` and `value`; a wire's `a` and `b`; a label's `at` and
`text`); the example above abbreviates them. `change.dirty` is omitted for a validated no-op.
`validate` returns `{base_revision, change}`; `undo` and `redo` return `{change}`.

As built at context C2.2 (2026-12-15, `crates/omnia-agent/src/edit_delta.rs`): `circuit` is one
`RenderedView` (`view: "since"`, its `lines` or `rows` by the resolved format, and optional
`elided.next`). Each edit result is frozen per session under a deterministic identity
(`preview_id`, resolved format, effective budget); preview and matching apply share the frozen
pages and opaque page cursors (`e1_`), text handles (`t1_`) and text cursors (`tc1_`) that
`context` resolves from the retained result independently of live revisions. Results stay while
an AK5 idempotency entry replays them, otherwise the newest 256 per session; eviction, session
end or document close returns `stale_cursor`. `validate` and `apply_job` schemas do not accept
`circuit`. Preview and apply reserve the larger of their two envelopes, so an uncached apply pages
like its preview (AINV2). `context` enforces its own effective budget on frozen pages (CINV11):
an over-budget lone page is `limit_exceeded {context_budget}`, and in a composite request
frozen and live views share one CK10 allocation in request order, so a frozen page larger than
its share (or any view below the share minimum) returns as an elision whose cursor runs it
alone. `tc1_`
text cursors are also accepted as top-level cursor views. Malformed frozen tokens are
`schema_violation` before any `stale_cursor` check.

Read results as built at A1.4 (`src/read.rs`, 2026-11-22):

- Paging (AK4) is keyset paging. `next_cursor` is the id of the last item on the page (for
  example `wire:7`) and is present exactly when more items follow, so a last page that is
  exactly full has none. The next page holds the items after the cursor in canonical order, so
  a cursor stays usable across edits: removed items vanish and none repeats. A `cursor` that is
  not an item id is `schema_violation` at `/params/cursor`; a `limit` of 0 at `/params/limit`;
  over AK4 is `limit_exceeded {page_size}` first, as in the decoder. The read layer reports
  envelope-space pointers; the MCP form drops the leading `/params` (9.1).
- `query` modes: `envelope` is `Doc::query` (a part's body and pins), `within` is
  `Doc::query_within` (WD8 Enclosed), `touching` is `Doc::query_touching` (WD8 Intersecting),
  with those functions' inclusive edge rules. `inspect`'s `area` pages the items the `envelope`
  mode finds there; its summary and nets always cover the whole document. `cursor` and `limit`
  are checked whether or not `include` names `items`.
- A net is one of `omnia-doc`'s nets (D2): wire ends, pins and labels at points, joined by
  wires and by equal label text. Every live pin, wire and label is in exactly one net, and a
  lone pin or label is a net of its own. `nets {at}` is empty when no wire end, pin or label sits
  exactly at `at` (a wire's interior is no connection point); `nets {wire}` on a missing wire is
  `unknown_item`. The nets are grouped through `Doc::net_of` and `Doc::net_at`; no `NetId`
  leaves `read.rs`.
- A part's `symbol` is its symbol's name from the library; a part whose symbol id the library
  lacks makes an items read `internal`, never a guessed name.
- The symbol catalog (`omnia://symbols`, 10.2) is `read::SymbolInfo {name, bounds, width,
  height, pins: [{number, at}]}`, in symbol id order, with `width` and `height` the bounds'
  extent in nanometres (K7's placed size) and pins in the order a `PinRef` indexes. It has no
  committed schema yet: resources are A1.8's, which publishes one beside the resource.

Planner query results as built at A2.1 (`src/plan_tools.rs`, 2026-11-30):

- `route {doc_id, from, to, first_leg?}` calls `omnia_doc::route::route` (`WD4`, `WINV10`;
  `first_leg` is `"horizontal"` or `"vertical"`, defaulting to `"horizontal"`). `from` and `to`
  accept any `Point` (out-of-sheet or off-lattice endpoints return `{"status": "blocked",
  "blocker": {"kind": "sheet"}}`, matching direct calls; `from == to` returns `wires: []`).
  Otherwise it returns `{"status": "routed", "wires": [{"a": [..], "b": [..]}, ...]}` or
  `{"status": "blocked", "blocker": <Blocker>}`.
- `snap {doc_id, at, radius, grid?}` calls `omnia_doc::snap` (`WD5`; `at` inside K1, `radius >= 0`,
  `grid >= 1` defaulting to `GRID_NM`). It returns a `kind`-tagged target: `pin {part, pin, at}`,
  `wire_end {wire, at}`, `junction {at}`, `wire_body {wire, at}`, or `grid {at}`.
- `hit {doc_id, at, tolerance}` calls `omnia_doc::hit_test` (`at` inside K1, `tolerance >= 0`).
  It returns `{"hit": {"item", "at"}}`, or `{}` when nothing lies within `tolerance`.

SVG render result as built at A2.4 (`src/render.rs`, 2026-11-30):

- `render_svg {doc_id, area?, theme}` renders the document (or optional K1-validated `area`) to a
  deterministic SVG string `{"svg": "..."}` using `SymbolArt::write_svg`, wires, junctions
  (`Doc::junctions`), and XML-escaped labels with colours exclusively from `omnia-theme` tokens
  (`graphite` / `gray`, `INV6`, `K5`–`K8`). When `area` is omitted, the viewBox fits all content
  plus a deterministic margin (or a default empty-sheet viewBox).

### 9.4 Errors

```json
{
  "schema": "omnia.agent/1", "doc_id": "d1", "revision": 12,
  "error": {
    "code": "stale_revision",
    "message": "expected revision 12, document is at 14",
    "retryable": true,
    "details": { "expected": 12, "actual": 14 },
    "hint": "read the document again and rebuild the request"
  }
}
```

| Group | Codes |
| --- | --- |
| Protocol and schema | `invalid_request`, `schema_violation {path}`, `unknown_operation`, `limit_exceeded {limit, value}`, `unsupported_in_mode`, `protocol_version_unsupported` |
| Resolution | `document_not_found`, `unknown_symbol`, `unknown_item` (`{}` on item lookups; `{suggestions}` on `context` unknown handles, `CK13`) |
| From `CommandError` | `out_of_bounds`, `invalid_wire`, `missing_item {item}`, `duplicate_item {item}`, `invalid_text_field {item, field}`, `follow_no_route {from, to, blocker}` (`Follow`), `segment_blocked {blocker}` (`Segment`), `wire_capture {wire, blocker}` (`Capture`), `off_lattice {at}` (`OffLattice`) |
| Concurrency | `stale_revision {expected, actual}`, `preview_mismatch`, `idempotency_conflict`, `user_gesture_in_progress`, `nothing_to_undo`, `nothing_to_redo` |
| Approval | `approval_required {approval_id, tier, effect, effect_digest}`, `approval_denied` |
| Files | `path_outside_root`, `file_exists`, `io_error`, `unsupported_file_version` |
| Jobs | `cancelled`, `job_not_found` |
| Context (context-plan.md CK12, from C2.1) | `stale_cursor`, `unknown_revision`, `ambiguous_handle {candidate_count, candidates}` |
| Other | `internal` |

Amended at A1.3 (2026-11-21), so the plan follows the code. The wiring tasks had already added
`Segment`, `Follow`, `Capture` and `OffLattice` to `CommandError`, so all of them have codes
now and AINV10's exhaustive mapping covers them; `Capture` and `OffLattice` gained the new codes
`wire_capture` and `off_lattice`. The three item codes carry the ids `CommandError` already
holds. `nothing_to_redo` is added for `omnia_redo`. `limit` is one of `request_bytes`,
`file_bytes`, `operations`, `page_size`, `open_documents`, plus `context_views` and
`context_budget` (added at context `C2.1` for `CK10`); `effect` one of `edit`,
`write_file`, `overwrite_file`, `discard_unsaved`. A `blocker` is
`{"kind": "pin", "part", "pin"}`, `{"kind": "body", "part"}` (W5.1), `{"kind": "wire_end" | "wire_body" | "overlap", "wire"}`,
`{"kind": "label", "label"}` or `{"kind": "sheet"}`. Codes without details carry `"details": {}`.
`retryable` is fixed per code: true for `stale_revision`, `user_gesture_in_progress`, `approval_required` and `io_error`. The
schema pins it per code and the decoder refuses an error whose flag contradicts its code.

### 9.5 Schema files

JSON Schemas for every request, response and operation are generated by a hand-written module
in `omnia-agent` and committed under `crates/omnia-agent/schema/`. A test regenerates them and
fails on any difference (AINV11), the way `cargo xtask tokens` is checked. No schema crate is
added (AQ3).

As built at A1.3: dialect JSON Schema 2020-12; files `request.json` and `response.json` cover
every available operation, and each available operation has `<op>.params.json` (its `params`
in the envelope), `<op>.arguments.json` (its MCP `inputSchema`: the params plus
`idempotency_key` where 11.2 allows it) and `<op>.response.json` (its envelope, the MCP
`outputSchema`), each self-contained with `$defs`. Operations the catalog does not list yet
(the A3 job tools) have no committed files. Keys are printed sorted, so the bytes do not depend
on `serde_json` features. The schemas state the ranges the codecs hold: id patterns spell
exactly `0..=4294967295` (items) or `0..=18446744073709551615` (documents, jobs), every 64-bit
integer has its maximum, and bounds corners lie inside K1. The decoders validate against these
same schemas with a hand-written validator for the keywords the module emits (section 9.1). It
compares integers exactly, also beyond 64 bits. `response.json` ties each result to its
envelope: a document's result requires `doc_id` and `revision` there too. Every envelope schema
forbids `result` and `error` together on its own (`not`), whatever its branches require.
After a deliberate change, `OMNIA_BLESS_SCHEMAS=1 cargo test -p omnia-agent ainv11` rewrites
the directory; without the variable the test only compares. Property tests check that every
serialized DTO validates against its published schema text, with no codec in the check.

## 10. MCP mapping

### 10.1 Tools

Tier is the AD7 tier. Annotations are MCP tool annotations.

| Tool | Tier | Annotations | Milestone |
| --- | --- | --- | --- |
| `omnia_capabilities` | 0 | read-only, idempotent | A1 |
| `omnia_new` | 0 | not destructive | A1 |
| `omnia_open {path}` | 0 | read-only | A1 |
| `omnia_inspect {doc_id, include, area?, cursor?, limit?}` | 0 | read-only, idempotent | A1 |
| `omnia_query {doc_id, area, mode: envelope \| within \| touching, cursor?, limit?}` | 0 | read-only, idempotent | A1 |
| `omnia_nets {doc_id, at? \| wire?}` | 0 | read-only, idempotent | A1 |
| `omnia_validate {doc_id, expected_revision, operations}` | 0 | read-only, idempotent | A1 |
| `omnia_preview {doc_id, expected_revision, operations, circuit?}` | 0 | read-only, idempotent | A1 |
| `omnia_apply {doc_id, expected_revision, operations, preview_id?, idempotency_key?, circuit?}` | 1 | not destructive, not idempotent | A1 |
| `omnia_apply_job {doc_id, expected_revision, operations, idempotency_key?}` | 1 | not destructive, not idempotent | A3.3 |
| `omnia_undo`, `omnia_redo {doc_id, expected_revision}` | 1 | not destructive | A1 |
| `omnia_save {doc_id, path?, approval?}` | 2 or 3 | destructive | A1 |
| `omnia_close {doc_id, discard_unsaved?, approval?}` | 0 or 3 | destructive | A1 |
| `omnia_request_status {idempotency_key}` | 0 | read-only | A1 |
| `omnia_route {doc_id, from, to, first_leg?}`, `omnia_snap {doc_id, at, radius, grid?}`, `omnia_hit {doc_id, at, tolerance}` | 0 | read-only, idempotent | A2 |
| `omnia_render_svg {doc_id, area?, theme}` | 0 | read-only, idempotent | A2 |
| `omnia_job_status`, `omnia_job_cancel` | 0 | — | A3; `jobs.rs` model in A3.1, wired and listed in A3.2 |
| `omnia_sim_erc {doc_id}` | 0 | read-only, idempotent | sim S4.1 (`SD8`, `SD14`, `XD8`) |
| `omnia_sim_run {doc_id, engine?, analysis, probes?}` | 0 (+ bounded worker) | read-only | sim S4.1 (`SD14`, `SQ10`, `AD7`) |
| `omnia_sim_results {doc_id, sim_run_id, signal?, cursor?, limit?, stride?}` | 0 | read-only, idempotent | sim S4.1 (`SD14`) |
| `omnia_sim_measure {doc_id, sim_run_id, signal, measures, t_start?, t_stop?}` | 0 | read-only, idempotent | sim S4.1 (`SD14`, `SK5`) |
| `omnia_context {doc_id, views, budget?, format?}` | 0 | read-only, idempotent | context C2.1 (`circuit?` on preview and apply: C2.2) |

Every tool declares an `inputSchema` and an `outputSchema`. A result carries
`structuredContent` (the 9.1 envelope) and a text block with the same JSON. One exception
(context-plan.md CD10, CQ3): for a successful `omnia_context` response in `lines` format,
`structuredContent` is still the 9.1 envelope (its views hold `lines: [string]`) and the text
block is those lines joined by newlines instead of the serialized JSON. `format: "json"`
responses, errors, a response that mixes frozen `lines` pages with `rows`, and every other tool
keep the serialized JSON text.

A tool's arguments are its operation's params, plus `idempotency_key` for `omnia_apply`, `omnia_apply_job`,
`omnia_undo`, `omnia_redo` and `omnia_save` (11.2); the `inputSchema` is `<op>.arguments` and
the adapter decodes it with `Request::from_arguments`, which gives the same request as the
envelope. `tools/list` is built from the catalog, and the catalog lists only operations whose
milestone is delivered (`OpSpec::available`): an operation that is defined but not available
keeps its DTOs, is refused as `unknown_operation`, and has no committed schema. The job tools
were unavailable until A3.2 wired them over MCP (A3.1 delivers `crates/omnia-agent/src/jobs.rs`).

Tool failures are results with `isError: true` and the structured error, so the model can read
and correct them. Only malformed JSON-RPC messages and unknown tool names are JSON-RPC protocol
errors.

### 10.2 Resources

| URI | Content | Subscribable |
| --- | --- | --- |
| `omnia://capabilities` | Same as `omnia_capabilities` | No |
| `omnia://schema/{name}` | The JSON Schemas of 9.5 | No |
| `omnia://docs` | Open documents: `doc_id`, path, revision, dirty flag | `list_changed` |
| `omnia://doc/{doc_id}` | Summary | `updated` on every revision change |
| `omnia://doc/{doc_id}/items{?cursor}` | Items in id order, paged | Yes |
| `omnia://doc/{doc_id}/nets` | Canonical nets | Yes |
| `omnia://symbols`, `omnia://symbols/{name}` | Pins, bounds, placed size (K7) | No |
| `omnia://jobs/{job_id}` | Job state (A3) | Yes |
| `omnia://doc/{doc_id}/context` | The context summary view (context-plan.md CD8, an empty-`views` `omnia_context` call) as `text/plain` lines, built by context C2.3 | `updated` on every revision change |

Tools duplicate the key resources because client support for resources varies.

### 10.3 Prompts

Static, versioned with the schema, each with a transcript fixture:

- `omnia_inspect_sheet {doc_id}`: read the summary and nets; report free ends and nets with a
  single pin.
- `omnia_place_and_wire {doc_id, parts, connections}`: the section 13 loop as instructions.
- `omnia_safe_edit_loop`: the verification protocol of section 13.

### 10.4 Notifications

| Direction | Message | When |
| --- | --- | --- |
| Server to client | `notifications/resources/updated` | A subscribed document's revision changes, or a subscribed job's state or progress changes (A3) |
| Server to client | `notifications/resources/list_changed` | Documents open or close; jobs start (A3) |
| Server to client | `notifications/progress` | While the request that supplied the `progressToken` is in flight (A3, 11.5) |
| Server to client | `notifications/message` | Logging, level-filtered |
| Client to server | `notifications/cancelled` | Names an in-flight request by `requestId` and sets its cancel token; a returned job is cancelled with `omnia_job_cancel` |

The catalog is fixed for a mode, so `tools/list_changed` is sent only when app mode attaches
or detaches (A4). stdout carries only protocol messages; logs go to stderr.

The table is the handshake era's (2025-11-25 and 2025-06-18). Section 10.5 gives the
stateless era's forms.

### 10.5 Protocol eras (AK1)

Added at A0.2 (2026-11-20). The pinned revisions span two eras, and one `omnia mcp` process
serves both (AQ2). The service and the application payloads (tool arguments, `structuredContent`,
resource contents, error `details`) are the same in both. The protocol envelopes differ:
`mcp.rs` serializes each era's results, errors and notifications. A1.8 reads the pinned
specification pages before coding; the summary below is what A0.2 read and is not a substitute.

| | Handshake era: 2025-11-25, 2025-06-18 | Stateless era: 2026-07-28 |
| --- | --- | --- |
| Version | `initialize` negotiates one revision for the process | Each request's `_meta` carries its revision (`io.modelcontextprotocol/protocolVersion`) and the client's capabilities (`io.modelcontextprotocol/clientCapabilities`), both required; there is no handshake |
| Unknown or missing version | Answer `initialize` with 2025-11-25, the newest handshake revision pinned | An unsupported revision gets `UnsupportedProtocolVersionError` (`-32022`), `data: {supported, requested}`, with `supported` listing AK1. Missing required `_meta` is invalid params (`-32602`) |
| Discovery | `initialize` result | `server/discover`, which the server must implement |
| Results | As in 10.1 | As in 10.1, with `resultType`: `"complete"` for a finished result (the core also defines `"input_required"`, which Omnia does not use). Complete results of `tools/list`, `prompts/list`, `resources/list`, `resources/templates/list` and `resources/read` carry the caching hints `ttlMs` and `cacheScope` |
| Subscriptions | `resources/subscribe`, then `notifications/resources/updated` | `subscriptions/listen` (requesting `notifications.resourceSubscriptions`), then `notifications/resources/updated`, tagged with the listen request |
| Logging | Optional `logging/setLevel`, then `notifications/message` | `notifications/message` only when the request carries `io.modelcontextprotocol/logLevel`. Protocol logging is deprecated in this revision; Omnia supports it because 10.4 lists it, and A1.8 may drop it here |
| Liveness | `ping` | None (removed) |
| Progress, cancel | `notifications/progress` from the server, correlated by `progressToken`; `notifications/cancelled` from the client, correlated by `requestId` | The same. stdio has one channel each way and no per-request streams: progress goes on stdout, cancellation arrives on stdin. Progress stops when its request completes |
| Server-to-client requests | None used | None: the server never sends a request |

Selection on stdio is Omnia's policy, not the specification's. The specification lets a
dual-era server serve both eras at once on one process; Omnia picks one per process, which
matches how clients open a connection. The first valid request decides: `initialize` puts the
process in the handshake era for its lifetime. Any other request carrying a `_meta` revision,
typically a client's `server/discover` probe, puts it in the stateless era, where every request
is handled by its own `_meta` revision. After that, a message of the other era is refused as a
protocol error. No era is chosen by guessing from other fields. A dual-era client that probes
with `server/discover` and gets a recognised version error stays in the stateless era and
retries with a supported revision.

The stateless era has no protocol-level session. Each request carries its own protocol
metadata. Documents and jobs are reached through explicit handles (`doc_id`, `job_id`, the
idempotency key) or resource URIs, and `omnia://docs` lists the open documents. The process is
only the storage lifetime of those handles (11.1): they expire when it exits.

## 11. Semantics

### 11.1 Sessions and documents

- A session is one transport connection: one stdio process, one JSON-lines stream, later one
  HTTP session. In the stateless protocol era (10.5) MCP has no protocol-level session; the
  stdio process is then only the storage lifetime of the handles below, which every request
  names explicitly (`doc_id`, `job_id`, idempotency key, or a resource URI) and which expire
  when the process exits.
- A session holds its open documents (`doc_id` → document, path, `saved_revision`), its
  `WiringPrefs` (WK10 defaults), its idempotency cache, its approval grants and its jobs.
- `doc_id`s are never reused within a session. A document is dirty when
  `revision != saved_revision`.
- In app mode the session attaches to the document the person has open. Both share one
  revision and one history.

### 11.2 Idempotency

- `idempotency_key` is optional on apply, apply_job, undo, redo and save, and refused on every other
  operation. In the envelope it sits beside `op` and `params`; in MCP tool arguments it sits
  beside the params fields (9.1). `request_status` takes the key as its only param.
- The session caches key, canonical request hash and full response for AK5 entries.
- The same key with the same request returns the stored bytes and applies nothing (AINV7). The
  same key with another request is refused with `idempotency_conflict`.
- After a lost reply, `omnia_request_status(key)` answers `not_run`, `applied {op, revision,
  response}`, `accepted {op, revision, response}` for a successful `apply_job` start,
  or `failed {error}`. `op` names the stored request's operation, one of apply, apply_job,
  undo, redo and save, and `response` is a successful response of that operation; a request
  that failed is reported as `failed`. Schema and decoder both refuse any other combination.
- The revision guard prevents a blind retry from applying the edit twice. A synchronous
  edit that advanced the revision is refused as stale. An unkeyed job start, or one whose
  key was evicted, may enqueue another job while the revision is unchanged; at most one
  of those jobs can commit an edit at that starting revision.

As built at A1.5 (`src/service.rs`, 2026-11-22):

- The canonical request hash is a 64-bit FxHash of `Request::to_json`, the envelope both wire
  forms decode to, so a replay may arrive in either form (ATC-edit-03). The cache is checked
  before anything else about a keyed request, including whether its document exists.
- Stored: every success, and every failure whose code is not retryable (`missing_item`,
  `document_not_found` and so on), which `request_status` reports as `failed`. Not stored: a
  retryable failure (`stale_revision`, `user_gesture_in_progress`, and from A1.6
  `approval_required` and `io_error`). It applied nothing and its code invites a retry, so a
  retry under the same key is a fresh attempt, and `request_status` answers `not_run` until an
  entry is stored. `idempotency_conflict` is never stored.
- When AK5 entries are held, the oldest is evicted first. An evicted key answers `not_run`
  (AQ11: retention is per session, in memory). A retry is refused as stale if its expected
  revision no longer matches; a job-start retry can enqueue again if it still matches.
- `idempotency_conflict` and `request_status` responses carry no `doc_id` or `revision`.

### 11.3 Preview identity

`preview_id` is a 64-bit hash (FxHash, `rustc-hash`, already a dependency) of `doc_id`,
`base_revision`, the canonical operation bytes and the follow policy. `apply` with a
`preview_id` hashes its own request; a difference is refused with `preview_mismatch`. The hash
binds a commit to its preview and an approval to an effect. It is not a security token (AQ10).

As built at A1.5 (`src/preview.rs`): the hash input is a domain tag, the `doc_id` and the base
revision as fixed-width integers, the length and bytes of the operations' canonical JSON, and
the session's wiring preferences that shape their commands: the follow policy
(`follow_on_move`, the pin threshold, `invert`) and `delete_wires_with_part` (see 11.4a).
Nothing is stored: an id that matches is the id a preview of exactly this request at this
revision returns, so `apply` needs no record of earlier previews. A preview id from another
document, revision or operation list is `preview_mismatch`; a stale `expected_revision` is
refused first.

### 11.4 Undo and redo

- `omnia_undo` and `omnia_redo` require `expected_revision`.
- Every apply, undo or redo by anyone advances the revision. If `expected_revision` equals the
  revision the agent's own apply returned, the top of the undo stack is provably that commit.
  No new document API is needed.
- If the person edited in between, the agent is refused with `stale_revision` and cannot undo
  the person's work (ATC-edit-06).

### 11.4a Request handling as built at A1.5

Added at A1.5 (2026-11-22: `src/service.rs`, `src/host.rs`, `src/ops.rs`, `src/preview.rs`,
`src/diff.rs`).

- Order of checks for a document request: the session; for a keyed request the idempotency
  cache (11.2); `doc_id` (`document_not_found`); for `apply`, `apply_job`, `undo` and `redo` a gesture
  (`user_gesture_in_progress`); `expected_revision` (`stale_revision`), also for `validate`
  and `preview`; for `apply` the `preview_id` (`preview_mismatch`); the symbol names
  (`unknown_symbol`); then the document's own verdict on the one `Command` (the
  `CommandError` codes of 9.4). `undo` and `redo` with nothing to step are `nothing_to_undo`
  and `nothing_to_redo`.
- Operations become commands one to one (9.2). `move` and `reorient` build their
  `FollowPolicy` from the session's `WiringPrefs` (WK10 defaults) and `invert_follow` (WK3:
  `follow_policy(invert_follow)`, defaulting `invert_follow` to `false` when omitted);
  `delete` passes `with_wires` (defaulting to `false` when omitted, per WQ4 and WD10).
- `validate` and `preview` apply the command to a fork (`Doc::fork`) and only read the live
  document. `apply` previews first, so every refusal and the diff are found before the live
  document is touched (AINV4), then commits the same command through `DocHost::apply`; its
  `Change` carries the live document's lineage and yields the same response fields as the preview
  (AINV2, CD18).
- The diff (9.3) is built from `Change`'s membership and `CINV12` edit lists: `added` and
  `removed` are the change's ids read in the after and before documents, and `modified` are
  the surviving ids in `edited_parts`, `modified_wires` and `modified_labels` whose projected
  fields differ. It is one page of at most AK4's default (500) entries, filled from `added`,
  then `removed`, then `modified`, each sorted by kind and id; items past the page cap are not
  hydrated and `truncated` says whether any were left out. The change always lists every id.
- A response about an open document carries its `doc_id` and its revision after the request,
  errors included (a refusal reports the unchanged revision). `document_not_found` carries
  neither, nor do `capabilities`, `request_status` and `idempotency_conflict`.
- `new` registers an empty document at revision 0 with `saved_revision` 0, and enforces AK6: a
  ninth open document is `limit_exceeded {open_documents, 9}`. `doc_id`s count from `d1` per
  session and are never reused. Sessions are separate: their documents and keys do not mix.
- Files and approvals (built at A1.6, see 12.1): `open`, `save`, and `close` (including dirty
  documents) are wired through `Policy`, `Roots`, and the session's `ApprovalStore`. `open`
  validates paths inside roots, checks AK6 before reading, enforces AK2, RON v4/v3 (or migrated v2)
  and `SymbolLibrary::check_doc` (`PD8`), and records
  the canonical path and `saved_revision`. `save` re-validates a stored path or resolves a
  supplied `path` (untitled `save` without `path` is `schema_violation` at `/params/path`),
  guards overwrites at tier 3 and new files at tier 2, writes via a sibling temporary file, and
  updates `path` and `saved_revision`. `close` of a clean document answers `{discarded: false}`;
  `close` of a dirty document requires both `discard_unsaved: true` and a matching tier 3
  approval and answers `{discarded: true}`.
- Error pointers: the service reports envelope-space pointers (`/params/cursor`, as `read.rs`
  does). `service::in_form(response, Form::Arguments)`, which `AgentService::handle_in`
  applies, drops the leading `/params` for the MCP arguments form (`/params` alone becomes
  `""`), also inside a `request_status` that reports a failure. Successes are unchanged.
- An unknown `SessionId` is `internal`: sessions are issued by the service, so a transport that
  names another has a bug.

### 11.5 Jobs, progress and cancellation (A3)

- A1 operations are synchronous and bounded by AK2 to AK6.
- Long work becomes a job: `job_id`; state `queued`, `running`, `succeeded`, `failed`,
  `cancelled_by_client` or `cancelled_by_system`; progress `{completed, total, unit, message}`.
- Jobs are step functions the host advances: a thread loop headless, GPUI's background
  executor on a fork in the app (D8).
- Cancellation is cooperative: the cancel token is checked between steps.
- A job that edits computes on a fork and commits once at the end, as one `Command`, only if
  the document's revision and lineage (`CD18`) have not changed (and no user gesture is active,
  `AINV13`); otherwise it ends `failed` with `stale_revision` (or `user_gesture_in_progress`).
  Simulation jobs (`sim_run`, `S4.1`) never edit the document (`JobOutcome::ReadOnly`), run Run
  preflight (document ERC + request probe validation + lowering) before enqueueing, report
  percentage progress (`unit: "percent"`), and cancel their underlying solver handle (terminating
  `omnia-ngspice-worker` or stopping `RIS-C`) on client cancel, document close, or session EOF.
- MCP: every AK1 revision uses Omnia's job tools (`omnia_job_status`, `omnia_job_cancel`)
  and `omnia://jobs/{id}` with subscriptions, by era `resources/subscribe` or
  `subscriptions/listen` (10.5); nothing polls (AQ15). Omnia never advertises tasks: no
  `capabilities.tasks` in either handshake revision's `initialize` result, and no
  `io.modelcontextprotocol/tasks` in `server/discover`'s extensions. The published
  specifications permit all three omissions. For context, checked at A0.2 (2026-11-20):
  2025-06-18 has no task primitive; 2025-11-25 added Tasks to the core, marked experimental and
  negotiated by capability; 2026-07-28 moved them into that optional extension.
- While the request that starts a job is in flight, a `progressToken` on it maps to
  `notifications/progress`, and `notifications/cancelled` naming that request's `requestId` sets
  the job's cancel token. Progress stops when the request completes. Once the call has returned
  the `job_id`, updates go only through the job resource subscription, and the client cancels
  through `omnia_job_cancel`. A3.2 gives the stdio reader access to active tool call
  tokens while the server owns dispatch and job advancement. A starter links the
  call token to a child token owned by its registry job through `enqueue_with_cancel` or
  `enqueue_on_doc_with_cancel`. The headless loop advances pending jobs while stdin
  is idle and between requests. Those background steps emit resource updates.

A3.3 adds `apply_job {doc_id, expected_revision, operations}` (MCP
`omnia_apply_job`, tier 1, keyed, mutating, non-destructive, non-idempotent annotation).
It accepts the same edit operations and unchanged `AK2`/`AK3` limits as `apply`, without
a `preview_id`, and returns a queued `JobState`. The start response includes the target
document id and starting revision; subsequent status responses use the job resource.
A replayed idempotency key returns the original start response and never queues a second job.
For this operation `request_status` returns `accepted`, not `applied`: it acknowledges
job creation only and embeds the original start response, even after job failure or cancellation.
The client must read `job_status` or the subscribed job resource to determine the edit outcome.
A subsequent attempt after cancellation or execution failure uses a fresh key and the current
revision. Retryable failures before enqueue still leave the key unused, as in section 11.2.
Both the direct and stored successful start require `doc_id` and `revision` in the schema
and checked DTO API. Closing a document cancels its pending jobs by system, without cancelling
other documents' jobs. Each job has its own cancellation state and observes its call
token as a parent: cancelling a job never cancels the caller or sibling jobs, even if a
library host reuses a call token. Cancelling the parent still reaches all its child jobs.
Session close/EOF cancels remaining work. Terminal records are retained
for the session; no new queue or retention budget is introduced in A3.3.

The job captures a fork and session wiring preferences at enqueue. It prepares one command
per step in request order, then validates the complete `Command::Batch` on the fork and
returns that command for the registry's single guarded live commit. Progress has unit
`steps`, total `operations.len() + 1`, and advances from zero through command preparation
and final validation. The complete batch must be validated together to preserve document
normalization semantics. Validation and live commit are indivisible `Doc::apply` calls;
A3.3 makes no per-step latency or Orion budget claim. Cancellation requested during final
validation is checked again before commit. Command errors end the job as `failed`;
cancelled or stale jobs leave the live document unchanged. `apply` remains synchronous.
Both MCP and JSON-lines session loops advance jobs while
input is idle and between requests. JSON-lines emits only its request responses; clients
read job state with `job_status`. EOF ends the session and cancels pending work; the one-shot
`call` transport also ends its session after its response.

### 11.6 App mode (A4)

Designed at A4.1 (2026-12-06; **`HA4` approved by owner 2026-12-07**, accepting all five §11.6.6
defaults; `A4.2`–`A4.5` unblocked). Extends
`D7`, `D8`, `INV5`, `INV6`, `INV11`, `AD1`–`AD14`, `AINV1`–`AINV13`, `UD3`, `UD5`, `UINV1`,
`UINV6`, `UINV8`, `UINV12`, `UINV13`, and `plugin-plan.md` `ED11`/`EINV11`.

Core rules:

- A mutating request while a gesture is in progress is refused immediately with
  `user_gesture_in_progress` (retryable), leaving `Doc` and `revision` unchanged (`INV5`, `AINV13`).
- Agent work runs between frames on the UI thread. A `Doc::fork` for a preview, validation or job
  is taken there and compute runs on GPUI's background executor; any stale result is dropped (`D8`).
- A pending agent edit preview is drawn as ghosts in `OverlayView` while the in-app approval
  dialog is open, with zero `SheetView` repaints (`D7`, `INV11`).

#### 11.6.1 App host and UI-thread execution model (`A4.2`, `D8`)

**Ownership and tab mapping.** `AgentHost` (`crates/omnia-app/src/agent_host.rs`) is a GPUI
`Entity<AgentHost>` owned on the UI thread by the active `Shell` / `Workspace` window. It wraps
`AgentService<AppDocHost>` (`AD1`, `AD13`), a background-task table, and the per-window approval
queue. `AppDocHost` implements `omnia_agent::DocHost` by mapping each monotonic `DocHandle` to a
`WeakEntity<Document>` (one `Workspace` tab owns one `Entity<Document>`, holding its `Entity<Doc>`,
`Entity<SheetCanvas>`, attached `OverlayView`, `HistoryMark`, and `DocState`):

- **Session attach and tab visibility.** When an agent session attaches over the local channel
  (11.6.5), every open `DocState::Ready` tab in `Workspace` is bound into that session in tab
  order (`d1`, `d2`, …, monotonic and never reused within the session, 11.1). Both the active tab
  and non-active open tabs are addressable by `doc_id` because every tab retains its live
  `Entity<Doc>`, `SheetCanvas` and `OverlayView` across tab switches (`UINV8`). User-opened tabs
  bind into active sessions and emit `notifications/resources/list_changed`; user-closed tabs
  remove their `DocHandle`, cancel pending jobs for that handle by system (`JobRegistry::cancel_document`,
  11.5), dismiss any pending approval/ghosts for that tab, and emit `list_changed`.
- **Tab lifecycle operations.** `omnia_new` and `omnia_open` create a new `Entity<Document>` tab
  in `Workspace` (enforcing `AK6` on session-opened tabs and `AINV12` roots on `open`). `omnia_close`
  closes the tab (requiring `discard_unsaved: true` and Tier-3 in-app approval when dirty). A
  request targeting a tab in `DocState::Loading` or `DocState::Saving` is refused without mutating
  it (`io_error`, retryable); a closed or dropped tab returns `document_not_found`.
- **Non-destructive detach.** Unlike headless `HeadlessHost`, closing an agent session detaches
  the session's `doc_id` bindings without closing the user's open tabs in `Workspace`.

**AB3 workload after W5.1.** The stress sheets contain synthetic stubs inside symbol
bounds. At setup, select the nearest four parts that can move out and back with their
attached wires under WD4. Reject an incomplete group. Record the workload version and
part ids. The sheets, cadence, displacement, text and label operations and budget stay
fixed. Prior timing evidence applies only to the original workload.

**UI-thread scheduling and background compute (`D8`, `AB3`).**

- All `Entity<Doc>` borrows, `Doc::fork()` snapshots, gesture checks, and single-`Command` commits
  (`Doc::apply`, `undo`, `redo`) execute on the UI thread inside foreground turns scheduled via
  GPUI's foreground executor (`cx.spawn`) — never inside `Element::prepaint` or `Element::paint`.
- Each foreground wakeup processes at most one bounded request/commit/poll step and yields back to
  GPUI's event loop so pointer/keyboard input and frame draws (`B3`, `B5`, `B6`) interleave
  cleanly between agent turns.
- **Off-thread fork compute.** `validate`, `preview`, `render_svg`, `apply` pre-commit
  forecast/diff/ghost building, `apply_job` `BatchJob` steps, and `sim_run` capture a `Doc::fork()`
  together with `DocTarget { handle, base_revision, base_lineage }` and session `WiringPrefs` on
  the UI thread, then run compute on `cx.background_executor()`.
- **Copy-on-write discipline (`AD3`, `INV7`).** Every preview/job fork is dropped before the live
  `Doc::apply` runs on the UI thread so single-owner mutations (`strong_count == 1`) stay
  allocation-free on warm paths.
- **Stale-result drop (`D8`, `AD4`, `CD18`).** When a background task returns to the UI thread,
  `AgentHost` re-verifies that (1) the target `Entity<Document>` still exists and is
  `DocState::Ready`, (2) `doc.revision() == base_revision` and `doc.lineage() == base_lineage`,
  and (3) the call/session was not cancelled or disconnected. Any mismatch drops the background
  result without touching `Doc` or `OverlayView` and answers `stale_revision {expected, actual}`
  (or `document_not_found` / `cancelled`).

**Syncing mutations with `Workspace` and `omnia-canvas` (`D7`, `AD2`, `AD5`, `UINV6`).**

- `AppDocHost::{apply, undo, redo}` mutates `Entity<Doc>` solely through `Doc::apply`, `Doc::undo`
  and `Doc::redo` (`AINV1`) inside `doc_entity.update(cx, ...)` and calls `cx.notify()` on the
  `Entity<Doc>` only when a mutation succeeds.
- Because `Document` already observes `Entity<Doc>` (`Document::sync`), notifying `Entity<Doc>`
  updates `HistoryMark::Cursor` dirty state (`UINV6`), `can_undo`/`can_redo`, `(parts, nets)`
  counts, `TabStrip`, `CommandState`, `StatusBar`, `TitleBar`, and `AutosaveState` recovery
  triggers automatically; every agent commit is one ordinary undo step in the shared document
  history (`AD5`, 11.1).
- Immediately after a successful commit returns `Change`, `AppDocHost` calls
  `overlay.update(cx, |overlay, cx| overlay.on_doc_change(&change, cx))` on that tab's attached
  `OverlayView` (`canvas.read(cx).overlay()`). That applies `D7`'s dirty-rectangle filter so
  `CachedSheet` (`SheetView`) repaints only when `change.dirty` intersects `camera.visible()`,
  prunes removed items from hover/selection, closes any stale inline `LabelEditor`, refreshes
  snap markers and net highlight, and clears stale agent ghosts.
- On `omnia_save` success, `AppDocHost` updates `Document::set_path` (if changed) and
  `Document::mark_saved_at(cursor, cx)` so the tab's modified dot and title stay synchronized with
  the session's `saved_revision`.
- `AgentHost` observes `DocumentEvent::{Changed, Saved}` on bound tabs to emit
  `notifications/resources/updated` for subscribed `omnia://doc/{doc_id}*` URIs and to invalidate
  any pending approval or ghost bound to an older revision.

**As built at A4.2 (2026-12-07).**

- **Check-out turns.** `DocHost` returns `&Doc` without a GPUI context, so each `AgentHost`
  turn moves every bound tab's `Doc` out of its `Entity<Doc>` (`std::mem::take`; history,
  revision and lineage travel with it), runs the service on the owned values, and moves them
  back before the turn returns. Nothing else runs on the UI thread in between. The tab's gesture
  state is captured at check-out, and a tab the `Workspace` no longer lists is `document_not_found`.
  After a committing turn the host notifies the `Entity<Doc>` and hands each `Change` to
  `OverlayView::on_doc_change`.
- **UINV14 exception.** `AppDocHost::apply` is the one `Doc::apply` call in `omnia-app` outside
  tests (owner decision 2026-12-07; `ui-plan.md` UINV14). The scanner allows exactly one call there.
- **Tabs.** `new` and `open` make a tab through `Workspace::open_doc`, which activates it;
  `new` tabs are named "Agent document N". `close` closes the tab; `close_session` unbinds without
  closing tabs. A successful `save` updates the tab's path and saved cursor.
- **Built at A4.4 (2026-12-07).** `AgentService` now exports `bind_doc`, `unbind_handle`,
  `mark_handle_saved`, `doc_id_for_handle`, and `session_docs` (`AK6` cap, monotonic non-reused
  `DocId`s); `AgentHost::open_attached_session` and `AgentHost::sync_workspace_tabs` bind
  pre-existing open `Workspace` tabs in tab order and detach closed tabs (cancelling their active
  jobs by system), and `AgentHost` emits `AgentHostEvent::{DocsListChanged, DocUpdated, JobUpdated}`
  for local-channel resource notifications. Following `A4.3` merge integration, `omnia-app/src/lib.rs`
  wires `AgentHost` with `approval::app_policy(Roots::empty())` and `host.set_shell(shell.downgrade(), cx)`,
  and `omnia-app/src/agent_ipc.rs` dispatches app-mode requests asynchronously via
  `AgentHost::submit_with_cancel`, sweeps cancelled approvals on `cancel` frames, and tears down
  sessions via `AgentHost::detach_session` so open modals and preview ghosts dismiss on disconnect.
- **Still open after A4.4:** (2) Off-thread fork compute (`D8`). `validate`, `preview` and the
  `apply` forecast still run inside the UI-thread turn, because the service has no API split
  between compute and commit. (3) The gesture check on `close`. The service gates `apply`,
  `apply_job`, `undo` and `redo`, but not `close`.

#### 11.6.2 Gesture gate (`A4.2`, `AINV13`, `INV5`, `E3.4`, `EINV11`)

**Definition of an active user gesture.** A gesture is active for target `Entity<Document>` in
`Workspace` when **any** of the following holds on the UI thread:

| Category (`GestureBlockReason`) | Exact condition in `omnia-canvas` / `omnia-app` |
| --- | --- |
| `CanvasTool` | On target's `OverlayView`: `ToolState::Dragging(_)`, `ToolState::DraggingSegment(_)`, `ToolState::Wiring(w)` with `w.start.is_some()` (anchored uncommitted wire chain), `ToolState::Placing(p)` with `p.pressed`, `ToolState::Pasting(p)` with `p.pressed`, `ToolState::ZoomingArea(z)` with `z.is_dragging()`, or an active pointer `CaptureRecord` |
| `RubberBand` | On target's `OverlayView`: `is_rubber_banding()` (`rubber_band().is_some()`) |
| `InlineLabelEditor` | On target's `OverlayView`: `is_editing_label()` (`label_editor.is_some()`, uncommitted inline net-label edit) |
| `CanvasNavigation` | On target's `SheetCanvas`: `navigator().is_dragging()` (middle-drag or Space+left-drag pan) or an active touch pan/pinch gesture (`gesture_start.is_some()`) |
| `WorkspaceDrag` | On the owning `Workspace`: an active dock `Splitter` drag (`on_drag_start`..`on_drag_end`) or an active floating `InstrumentLayer` header drag (`drag.is_some()`) |

Explicitly **not** an active gesture: `ToolState::Idle`, `ToolState::Hovering(_)`, `ToolState::Wiring`
with `start.is_none()`, `Tool::Place`/`Tool::Label`/`Tool::ZoomArea` without an active press/drag
or open inline editor, an existing static selection, or a non-editing `K13` camera ease-out
animation (`SheetCanvas::is_animating()`).

**Refusal contract (`AINV13`, `AINV4`, `AINV9`, `EINV11`).**

- Checked immediately before every mutating operation (`apply`, `apply_job` at both enqueue and
  final pre-commit in `JobRegistry::finalize_execution`, `undo`, `redo`, and `close` on the
  target document; as built at A4.2 the service does not yet gate `close`, see 11.6.1) and before every `E3.4` plugin `PluginPatch` commit. Read-only operations
  (`inspect`, `query`, `nets`, `validate`, `preview`, `route`, `snap`, `hit`, `render_svg`,
  `sim_*`, `capabilities`, `request_status`, `job_status`, `job_cancel`) are never blocked by the
  gesture gate (`AINV3`).
- Refusal is **immediate** — never queued across the gesture (`plugin-plan.md` `ED11`, `EINV11`) —
  returning `user_gesture_in_progress` (`retryable: true`, `details: {}`, hint
  `"retry after the current gesture ends"`).
- **Zero side effects:** `Doc` and `Doc::revision()` do not change (`AINV4`, `AINV13`),
  `OverlayView` and `SheetView` are untouched, no idempotency entry is stored (11.2: retryable
  failures are never cached), and no approval grant is consumed (`AINV9`).

**Reusable shared API (`A4.2` and `E3.4`).**

`omnia-canvas` exposes `OverlayView::has_active_gesture(&self) -> bool` and
`SheetCanvas::has_active_gesture(&self, cx: &App) -> bool` covering the four canvas categories;
`Workspace` tracks `splitter_dragging: bool` alongside `InstrumentLayer::is_dragging()`.
`crates/omnia-app/src/agent_host.rs` exports one stateless UI-thread gate shared by both
`AppDocHost::gesture_active` (`A4.2`) and `PluginController` (`E3.4`, `crates/omnia-app/src/plugins/mod.rs`):

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureBlockReason {
    CanvasTool,
    RubberBand,
    InlineLabelEditor,
    CanvasNavigation,
    WorkspaceDrag,
}

pub struct GestureGate;
impl GestureGate {
    pub fn active_reason(
        workspace: &Workspace,
        target: &Entity<Document>,
        cx: &App,
    ) -> Option<GestureBlockReason>;
    pub fn is_active(workspace: &Workspace, target: &Entity<Document>, cx: &App) -> bool;
    pub fn check(workspace: &Workspace, target: &Entity<Document>, cx: &App) -> Result<(), AgentError>;
}
```

#### 11.6.3 Agent ghosts in `OverlayView` (`A4.3`, `D7`, `INV6`, `INV11`)

**Module and dependency boundary.** `crates/omnia-canvas/src/overlay/agent.rs` (`A4.3`) renders
pending agent edit previews inside `OverlayView`. Per section 5, `omnia-canvas` depends on
neither `omnia-agent` nor any protocol type; it defines a plain geometry/diff snapshot built from
`omnia-doc` types (`Part`, `Wire`, `Label`, `Pt`, `Rect`, `DocLineage`):

```rust
pub struct AgentGhostPart {
    pub symbol: SymbolId,
    pub at: Pt,
    pub orient: Orient,
    pub body: Rect,
}

pub struct AgentGhostMovedPart {
    pub before_body: Rect,
    pub after: AgentGhostPart,
    pub text_only: bool, // SetText with unchanged geometry
}

pub struct AgentPreviewGhost {
    pub base_revision: u64,
    pub base_lineage: DocLineage,
    pub added_parts: Vec<AgentGhostPart>,
    pub moved_parts: Vec<AgentGhostMovedPart>,
    pub removed_parts: Vec<Rect>,
    pub added_wires: Vec<Wire>,
    pub modified_wires: Vec<(Wire, Wire)>,    // (before, after)
    pub removed_wires: Vec<Wire>,
    pub added_labels: Vec<Label>,
    pub modified_labels: Vec<(Label, Label)>, // (before, after)
    pub removed_labels: Vec<Label>,
    pub added_junctions: Vec<Pt>,             // K6 dots present in after-fork only
    pub removed_junctions: Vec<Pt>,           // K6 dots present in before-doc only
    pub dirty: Option<Rect>,
}
```

`AgentHost` builds `AgentPreviewGhost` on the background preview fork (before dropping the fork)
from `Change`'s `added`, `removed`, `edited_parts`, `modified_wires`, `modified_labels` and the
`Doc::junctions()` set difference. All geometry is pre-resolved so painting `agent.rs` performs
zero warm heap allocations (`B10`) and uses only device-pixel-snapped quads, `CachedSheet`
symbol/dot alpha-mask sprites (`Window::paint_svg`), and `CachedSheet::text_cache()` — never
`paint_path` or `canvas()` (`D4`, `INV7`).

**Visual representation (`INV6`, `UINV1`, zero colour literals).** Every colour comes strictly
from existing `omnia-theme` tokens (`GRAPHITE` and `GRAY`), with distinct border/shape cues so
colour is never the sole differentiator:

| Diff kind | `omnia-theme` tokens | Layer 1 (halos/tints) | Layer 2 (foreground) |
| --- | --- | --- | --- |
| Added parts, wires, labels, `K6` junctions | `stage/snap`, `stage/ink` | `stage/snap` fill halo (`0.18` parts/labels, `0.26` wires at `wire_halo_dev`) | Solid outline (`stage/snap` `0.90`, `SELECT_OUTLINE_PX`), symbol sprite or `K9` LOD box (`stage/ink` `0.65`), snapped wire quad (`stage/snap` `0.90`, `wire_width_dev`), label outline + anchor dot + text above `K9` LOD, `K6` junction dot (`stage/snap` `0.90`) |
| Moved / modified parts, wires, labels | `stage/select`, `stage/select-halo`, `stage/ink`, `stage/ink-secondary` | `stage/select-halo` destination fill/wire halo (`0.24`) | Dashed origin footprint (`stage/ink-secondary` `0.55`) around `before`; solid destination outline (`stage/select` `0.90`) + symbol sprite (`stage/ink` `0.65`) / wire quad (`stage/select` `0.85`) / label anchor + text (`text_only` highlights the existing frame in `stage/select` + `stage/select-halo`) |
| Removed parts, wires, labels, `K6` junctions | `mark/conflict` | `mark/conflict` tint/wire halo (`0.18` parts/labels, `0.22` wires) | Dashed outline (`mark/conflict` `0.90`) + horizontal centre strike-bar quad (`mark/conflict` `0.85`, 2 logical px snapped) on parts/labels; dashed snapped wire quads (`mark/conflict` `0.90`); hollow `K6` ring (`mark/conflict` `0.90`) for removed junctions |

**Cache isolation (`INV11`, `D7`, `G6`).**

- `OverlayView` stores `agent_ghost: Option<AgentPreviewGhost>` and exposes
  `pub fn set_agent_ghost(&mut self, ghost: Option<AgentPreviewGhost>, cx: &mut Context<Self>)`.
- Agent ghosts **never** mutate `CachedSheet::hidden` (`sync_hidden_items` is untouched) and
  `set_agent_ghost` notifies **only** `OverlayView` (`cx.notify()`), never `self.sheet`.
- Showing, updating, swapping, or clearing agent ghosts produces **0** `SheetView` paints
  (`overlay.sheet_paint_count(cx)` delta == `0`, `INV11`).
- Painted inside `OverlayLayer::paint` as two `window.paint_layer` passes (Layer 1 halos/tints,
  Layer 2 foreground) immediately after selection/net-highlight and before tool snap markers.

**Lifecycle and staleness.**

- Mounted on the target tab's `OverlayView` when a Tier-1 edit approval becomes the active dialog
  in `ModalLayer`.
- Cleared immediately when: (1) the user clicks Approve or Reject (on Approve, the subsequent
  `on_doc_change` repaints only the dirty viewport area of `SheetView`); (2) `OverlayView::on_doc_change`
  observes `doc.revision() != ghost.base_revision || doc.lineage() != ghost.base_lineage`;
  (3) `OverlayView::set_document` switches documents; or (4) the client cancels
  (`notifications/cancelled` / `omnia_job_cancel`), disconnects, or the target tab closes.

#### 11.6.4 Approval dialog and tier policy in app mode (`A4.3`, §12.2, `AD7`, `AQ7`, `AQ10`, `AINV9`)

**Tier policy in app mode (`AD7`, `AQ4`, `AQ7`).** Headless mode keeps `Policy::headless` (`AQ4`:
Tiers 0–2 allowed, Tier 3 `RequireEcho`). App mode runs `Policy::app(roots)` with interactive
in-app approval enforced by `AgentHost` so the agent can never approve itself (`AD7`):

| Tier | Operations | App-mode rule | Session auto-approve (`AQ7`) |
| --- | --- | --- | --- |
| 0 | Reads, `validate`, `preview`, `new`, `open` inside roots, clean `close`, `request_status`, `job_*`, `route`/`snap`/`hit`, `render_svg`, `sim_*` | Auto-allow (no dialog, no ghosts) | n/a |
| 1 | `apply`, `apply_job` (pre-commit gate), `undo`, `redo` | Interactive approval dialog + `AgentPreviewGhost` on target tab, bound to `(doc_id, base_revision, base_lineage, preview_id/step)` via `effect_digest` (`AQ10`) | Opt-in `"Approve undoable edits for this session"` (off by default at every session start; memory-only, never persisted to `prefs.ron`; revocable anytime with Tools > "Ask Before Agent Edits", below; resets on disconnect) |
| 2 | `save` writing a new file inside roots (`WriteFile`) | Interactive approval dialog per request (no ghosts) | Never bypassed by Tier-1 session toggle |
| 3 | `save` overwriting an existing file (`OverwriteFile`); dirty `close` with `discard_unsaved: true` (`DiscardUnsaved`) | Interactive approval dialog per request in the app window (`AD7`). Wire `ApprovalEcho` does **not** bypass the app dialog; dirty `close` still requires `discard_unsaved: true` before any dialog opens | Never bypassed by Tier-1 session toggle |

**Turning auto-approve off (`AQ7`, `A4.6`).** The checkbox is on the dialog it stops from opening,
so the menu has the way back: Tools > "Ask Before Agent Edits" (`tools.ask_before_agent_edits`).
It clears the flag for every session, is enabled only while a session has it on
(`CommandState::agent_auto_approve`, `UINV5`), and can never turn it on. An edit already committed
stays; one still queued asks when it reaches the front. Home has no Tools menu, so the item is
reached from the workspace.

**Two-phase non-blocking flow.** Because `AgentService` is synchronous (`AD1`, `AINV8`) while the
GPUI UI thread must remain responsive to paint ghosts and handle modal input:

1. **Prepare & validate first:** `apply` runs its fork preview and diff off-thread before any
   dialog opens (`undo`/`redo` verify live `can_undo`/`can_redo` and open without preview ghosts
   because `Doc::fork()` resets undo/redo history); `apply_job` returns `JobStarted` immediately
   (`A3.3`), runs batch command/preview steps off-thread on `cx.background_executor()`, and
   enters the approval gate once validation succeeds (progress message `"awaiting approval"` while
   pending). Any invalid command, `stale_revision`, `preview_mismatch`,
   `nothing_to_undo`/`nothing_to_redo`, `path_outside_root`, or `user_gesture_in_progress` fails
   immediately without opening a dialog.
2. **Present & await:** `AgentHost` issues a deterministic `(approval_id, effect_digest)` (`AQ10`)
   and opens `AgentApprovalDialog` (`crates/omnia-app/src/approval.rs`) in `Shell`'s `ModalLayer`
   (`ModalKind::AgentApproval`, `MODAL_PRIORITY = 100`), mounting `AgentPreviewGhost` for Tier-1
   edits. If the target is a non-active tab, `Workspace` switches to that tab before showing the
   dialog so the person directly inspects the ghosts.
3. **Pre-commit re-check & single commit:** On `Approve`, `AgentHost` closes the dialog, clears
   ghosts, and synchronously re-verifies on the UI thread: (a) target tab still exists and is
   `DocState::Ready`; (b) `doc.revision() == base_revision` and `doc.lineage() == base_lineage`;
   (c) `!GestureGate::is_active(...)` (`AINV13`); and (d) for `save`, re-validates canonical path
   inside `Roots` (`AINV12`) and re-checks target file existence (a Tier-2 `WriteFile` whose target
   appeared on disk mid-dialog refuses rather than silently overwriting). The one-shot grant is
   consumed **strictly after** the guarded operation succeeds (`AINV9`): a stale, gesture-refused,
   or `io_error` commit never burns an approval grant.

**Dialog content, placement, and keyboard focus (`UD3`, `UD5`, `AD14`, `UINV1`, `UINV12`, `UINV13`).**

- Built with `dialogs::dialog_card` and `dialogs::attach_dialog_nav`, using `omnia-theme` tokens
  only (`UINV1`). Anchored inside `ModalLayer`'s occluding scrim (`active.shadow`, `UINV13`) at
  the top-right inset (`16 px` margin from the sheet area) rather than dead-centre so the sheet
  and its agent ghosts remain visible for inspection while pointer/scroll input behind the scrim
  is still blocked (`UINV13`).
- **Displayed fields** (all document-derived strings rendered strictly as inert data values, never
  spliced into instructions, `AD14`):
  - Tier icon (`mark/conflict` for Tier 3, `stage/select` for Tier 1/2), static operation heading
    (e.g. `"Approve agent edit"`, `"Approve file overwrite"`), and queue indicator (`"1 of N"` when
    `N > 1`).
  - Target tab name (`Document::name()`), `doc_id`, `base_revision`, and for Tier 2/3 file
    operations the resolved display path and explicit destructive warning text.
  - For Tier 1: operation count and static operation-kind breakdown (e.g. `2 place_part, 3 add_wires`),
    diff counts (`+added`, `~modified`, `-removed` across parts/wires/labels), `"nets changed"`
    badge when `change.nets_changed`, and a `"diff truncated"` notice when `diff.truncated`.
  - Monospace verification row showing `approval_id` (`ap-<n>`) and `effect_digest` (`ed-<16 hex>`).
  - Tier 1 only: `"Approve undoable edits for this session"` checkbox (unchecked by default, `AQ7`).
  - Action buttons: **`Reject`** (safe default focus, matching `UnsavedDialog`'s `Cancel` rule in
    `UINV13`) and **`Approve`** (primary variant for Tier 1/2; conflict-accented destructive
    confirmation for Tier 3).
- **Focus and modal interaction (`UD3`, `UQ14`, `UINV12`, `UINV13`):**
  - Opens via `ModalLayer::open_dialog(view, dialog.default_focus(), on_cancel, window, cx)`,
    dismissing any open menu/popover first (`Workspace::dismiss_chrome`). `KeyContext::Dialog`
    and `attach_dialog_nav` trap `Tab`/`Shift+Tab`/`Left`/`Right` within the dialog controls;
    `Enter` activates the focused control (`Reject` by default); `Esc` (`NavCancel`) triggers
    `Reject`. Closing calls `ModalLayer::close_and_restore(window, cx)`.
  - **No gesture interruption:** `AgentHost` never opens `AgentApprovalDialog` (or switches tabs)
    while any active gesture is running in the active window or while another modal (`UnsavedDialog`,
    `ErrorDialog`, `PreferencesDialog`, etc.) is open; the item stays queued until the window is
    idle and modal-free. If an urgent user modal (`CloseDirty`/`QuitDirty`) opens over an active
    approval, the approval is deferred back to the front of the queue with its ghosts cleared (or
    rejected cleanly on quit).
- **Rejection, cancellation, timeout, and queueing:**
  - `Reject` / `Esc` dismisses the dialog, clears ghosts, drops the pending challenge, and returns
    `approval_denied` (`retryable: false`; for `apply_job`, the job ends `failed` with
    `approval_denied`). Because `approval_denied` is non-retryable, a keyed replay under the same
    `idempotency_key` returns the stored refusal without re-prompting (11.2).
  - Live revision/lineage change or tab close while the dialog is open immediately dismisses the
    dialog, clears ghosts, and returns `stale_revision` / `document_not_found`.
  - Client `notifications/cancelled`, `omnia_job_cancel`, or bridge disconnect immediately
    dismisses the dialog, clears ghosts, and ends the call/job as `cancelled` /
    `cancelled_by_client` / `cancelled_by_system`.
  - **No auto-approve timeout:** the dialog never times out into approval; it waits until the user
    decides or the client cancels/disconnects.
  - **Queueing:** FIFO `VecDeque<PendingApproval>` capped at `MAX_PENDING_APPROVALS = 64` per
    session (matching `approval.rs`; excess concurrent requests fail with `limit_exceeded`). At
    most one dialog is open and only the head item's ghosts are drawn. Before presenting the next
    queued item, stale or cancelled entries are pruned silently; if the user enabled Tier-1
    session auto-approve on the previous item, queued Tier-1 items for that session still run the
    full pre-commit revision/lineage/gesture check so edits planned against an earlier revision
    fail cleanly with `stale_revision`.

#### 11.6.5 Local channel bridge and security boundary alignment (`A4.4`, §12.2)

**CLI attach surface (`crates/omnia-cli/src/bridge.rs`).**

- `omnia mcp --attach`, `omnia serve --attach`, and `omnia call --attach` connect to a running
  `omnia-app` instance over the local channel instead of instantiating an in-process
  `HeadlessHost` (without `--attach`, A1–A3 headless behavior is unchanged). An optional
  `--app-token-file PATH` flag (for isolated integration tests only) overrides discovery while
  still enforcing every token-file security check below.
- `omnia-cli` stays GPUI-free and async-runtime-free (`AINV8`, `AD1`): plain blocking `std`
  I/O threads and OS IPC primitives, with zero domain logic. On attach/detach, `mcp.rs` emits
  `notifications/tools/list_changed` per section 10.4.

**Endpoint and token file locations and permissions (§12.2).**

| Platform | Runtime directory (owner-only, created `0700` / owner-only DACL) | Transport endpoint | Token descriptor file |
| --- | --- | --- | --- |
| Linux | `$XDG_RUNTIME_DIR/omnia` (fail closed if `$XDG_RUNTIME_DIR` is unset/invalid; **never** fall back to `/tmp`) | Unix domain socket `agent.sock` (`0600`) | `agent.token` (`0600`) |
| macOS (dev parity) | `$XDG_RUNTIME_DIR/omnia` if set, else `$HOME/Library/Application Support/Omnia/run` (`0700`; **never** `/tmp`) | Unix domain socket `agent.sock` (`0600`) | `agent.token` (`0600`) |
| Windows | `%LOCALAPPDATA%\Omnia\run` (owner-only DACL, inheritance disabled; **never** `%TEMP%`) | Local named pipe `\\.\pipe\omnia-agent-<user-hash>-<pid>` (`PIPE_REJECT_REMOTE_CLIENTS`, owner-only DACL) | `agent.token` (owner-only DACL) |

- If loopback TCP is ever compiled for diagnostic use, both listener and bridge bind/connect
  literally to `127.0.0.1` (never `localhost` or any name that may resolve to `::1`, §12.2).
- **Token generation and descriptor:** On startup of the local listener (`crates/omnia-app/src/agent_ipc.rs`),
  `omnia-app` generates a fresh 256-bit (32-byte, 64 lowercase hex) session token from the OS
  CSPRNG (`BCryptGenRandom` on Windows, `/dev/urandom` on POSIX — zero new external crates) and
  writes `{"v":1,"pid":<u32>,"endpoint":"...","token":"<64 hex>"}` atomically into `agent.token`
  with owner-only permissions. Tokens are never logged or echoed in errors.
- **Fail-closed token file verification (`A4.4` done-when, §12.2):** Before reading `agent.token`,
  `bridge.rs` inspects both the parent runtime directory and the token file (via `symlink_metadata`,
  and on POSIX `O_NOFOLLOW` + `fstat` on the opened file descriptor to close TOCTOU):
  1. Rejects any symlink (on the token file or runtime directory).
  2. Rejects any non-regular file (directory, FIFO, socket, device).
  3. Rejects any file not owned by the current OS user (`uid == geteuid()` on POSIX; owner SID ==
     current user SID on Windows).
  4. Rejects any file accessible by group or others (`mode & 0o077 != 0` on POSIX; any non-owner /
     non-SYSTEM ACE on Windows).
  5. Has **no fallback path**: any failure prints a concise diagnostic to `stderr` and exits with
     code `1`.

**Framing, authentication, and disconnect cleanup.**

- **Framing:** Length-prefixed frames: `u32` big-endian payload length (strictly capped at `AK2` =
  8 MiB; any frame header > `AK2` closes the connection immediately without allocating) followed
  by compact UTF-8 JSON.
- **Mandatory first-frame handshake:** The bridge sends
  `{"type":"hello","protocol":1,"token":"<64 hex>","client":"mcp"|"serve"|"call"}`.
  `agent_ipc.rs` compares tokens in constant time; on mismatch or malformed hello it closes the
  connection immediately with no reply. On match, `AgentHost` opens one `SessionId`, binds the
  open `Workspace` tabs, and replies `{"type":"welcome","protocol":1,"session_id":<u64>,"docs":[...]}`.
- **Channel messages:** Bridge → App: `request {id, form, payload, progress_token?}`,
  `cancel {id}`, `subscribe {uris}`, `unsubscribe {uris}`, `ping`. App → Bridge:
  `response {id, response}`, `progress {id, progress_token?, progress}`, `resource_updated {uri}`,
  `resources_list_changed {docs}`, `pong`, `shutdown {reason?}`. 11.6.7 adds `features` to
  `welcome`, `client_info {name}` from the bridge, and the shutdown reason.
- **Disconnect and shutdown cleanup:** On bridge EOF/error, `agent_ipc.rs` notifies `AgentHost` on
  the UI thread, which closes that `SessionId` (detaching tab handles without closing user tabs),
  cancels all active jobs for that session by system (`CancelReason::System`), dismisses any open
  or queued approvals for that session, clears active ghosts from `OverlayView`, and drops the
  session's Tier-1 auto-approve flag. `mcp --attach` and `serve --attach` exit when their client
  closes standard input, once every request already sent is answered (one that waits for approval
  keeps the session until then). `mcp` first passes on what the app sent before the last answer. A
  Disconnect that cuts off a request still ends `mcp` with its reason; one that arrives after the
  last answer finds the session already ending, and `mcp` may exit normally. On app quit,
  `AgentHost` sends `shutdown`, cancels active jobs, stops the listener, and removes `agent.sock`
  and `agent.token`.
- **Security alignment (§12.2):** File `open`/`save` remain bounded to configured app roots
  (`Roots::empty()` by default if none are configured, refusing arbitrary disk paths per `AINV12`
  while keeping already-open tabs addressable by `doc_id`); no GUI input injection (`AD9`), no
  project-process access (`AD10`), all document text stays untrusted data (`AD14`), and all
  Tier-1/2/3 approvals execute strictly inside the app window (`AD7`).

#### 11.6.6 `HA4` sign-off checklist

Owner approved all five items at `HA4` on 2026-12-07 (each item's designed default is now **DECIDED**):

1. **Agent ghost visual grammar (11.6.3):** `stage/snap` solid + ink sprite for additions,
   `stage/select` + dashed `stage/ink-secondary` origin footprint for moves/edits, and
   `mark/conflict` dashed frame + horizontal strike-bar / hollow junction ring for removals —
   strictly existing `omnia-theme` tokens (`INV6`), zero `CachedSheet` repaints (`INV11`).
2. **Approval dialog layout and safe default (11.6.4):** Top-right inset inside `ModalLayer`'s
   occluding scrim (leaving the schematic centre and ghosts visible while blocking sheet input per
   `UINV13`), `Reject` as the default-focused button (`Enter`/`Esc` safe), monospace
   `approval_id`/`effect_digest` row, and Tier-1-only session toggle (`AQ7`, never persisted, never
   bypassing Tier 2 or Tier 3).
3. **Background-tab approval switching (11.6.4):** Switching `Workspace` to the target tab when
   presenting its approval modal (only when no active gesture or other modal is open in the window)
   so the user always inspects ghosts on screen before approving.
4. **Gesture gate scope (11.6.2):** Blocking mutations during active canvas drags, anchored wire
   chains (`start.is_some()`), pressed place/paste/zoom-area drags, rubber-band selection, open
   inline label editors, canvas pan/pinch drags, and workspace splitter/instrument drags — shared
   verbatim between `A4.2` (`AINV13`) and `E3.4` (`EINV11`), while allowing mutations during
   passive hover and non-editing camera animations.
5. **Local channel attach and default roots (11.6.5):** Explicit `--attach` flag on `omnia`
   subcommands, fail-closed owner-only token file with no `/tmp` or `%TEMP%` fallback, and
   `Roots::empty()` default for app-mode file paths unless explicit roots are configured.

**Amended at `HA6`, 2026-12-26 (owner).** While the Agent dock is on screen, a Tier 1 request is a
card in the dock instead of the dialog in item 2, and a request for a design that is not in front
offers "Show design" instead of switching tabs as in item 3 (AD15, 11.6.7). Item 1's grammar is
unchanged; 11.6.8 adds names and values and hides the person's selection outline. Items 4 and 5
stand.

#### 11.6.7 Agent dock: sessions, activity and approvals (DECIDED, HA6, 2026-12-26)

The dock's layout, toggle and setup text are ui-plan.md UD25. This section is what `AgentHost`
provides and how approvals behave there.

**Facts it starts from** (read in the code, 2026-12-26):

- The handshake says only `mcp`, `serve` or `call`. An MCP client gives its name later, in
  `initialize`, and `omnia-cli` does not pass it on.
- `agent_ipc.rs` accepts a `hello` with exactly four fields and closes the connection on a message
  type it does not know, so new fields and messages need negotiation.
- `AQ7` promises auto-approve is "revocable anytime". Its checkbox is on the Tier 1 dialog, which
  stops opening once it is on, so A4.6 added Tools > "Ask Before Agent Edits" (11.6.4).
- The app always starts with `Roots::empty()` and has no setting for roots. An attached agent's
  `open` and `save` are therefore always refused with `path_outside_root`, and the save dialogs
  of 11.6.4 are not reachable today (AQ18).

**Sessions.** `AgentHost` exposes a read-only view of attached sessions in attach order: client
kind, name if known, state, auto-approve flag and waiting count. The state is "Waiting for your
approval", "Working" (a call or job is in flight) or "Connected, idle". A client name is
self-reported: it is stripped of control characters, cut to AK9, drawn as inert text (AD14) and
never used for a decision. Without one the panel says "MCP client", "Command-line session" or
"Command".

**Name message.** `welcome` gains `"features": ["client_info"]`. Only when it is present may the
bridge send `{"type":"client_info","name":"…"}`, once, after `initialize`. An older app or bridge
on either side keeps working without a name. In the stateless era (10.5) the name is
`_meta["io.modelcontextprotocol/clientInfo"].name` of the first accepted request that carries
one; a refused request gives none. When that request is a tool call, the name is sent before it.
A blank name is not sent, and the bridge sends at most 256 characters; the app does the cleaning
and the cut to AK9. The app counts only the first message, even one whose name cannot be shown.
`serve` and `call` send none.

**Disconnect.** Sends `{"type":"shutdown","reason":"disconnected_by_user"}`, then runs 11.6.5's
disconnect cleanup. The bridge reports that reason instead of "app shut down". It ends the
session; it does not stop the client from attaching again (AQ17). `omnia mcp --attach` exits with
code 1 and "disconnected by the user in Omnia" on standard error; `serve --attach` ends the same
way at its next request. The shutdown is the last frame, so a call in flight ends in the bridge
with that reason. A request the app had received but not started never runs. When the app quits
the message has no reason, as before. Whatever closes it, a client that has not read what it was
sent within one second is cut off, so it can hold up neither Disconnect nor the app's exit.

**Activity.** One entry per finished request, attach and detach, newest first. An entry holds the
local time, a fixed label for the operation, counts, and the outcome (approved by you, approved
automatically, rejected, sheet changed, cancelled, or the error code).

- A one-operation edit names its part ("Set R4 to 22 kΩ"); a larger one uses
  counts ("Added 6 parts and 4 wires"). Names and values come from the document and stay inert
  (AD14).
- Repeats of the same read are joined into one entry with a count, so polling does not push edits
  out of the log. A read joins an earlier one with the same operation, design and outcome when its
  session has done nothing but read since; the joined entry moves to the top. (A6.1)
- A started job has no entry of its own until it ends; the entry then says how the job ended.
  Asking to cancel a job is a separate request with its own entry. A keyed request answered from
  the cache says "Already answered", whatever the first answer was. An accepted edit that changed
  nothing says so. Input that is not a valid request never reaches `AgentHost` and is not logged.
  (A6.1)
- Names and values are stripped of control, line-break and bidirectional formatting characters and
  cut to 64 characters each. (A6.1)
- Undo can appear only on an entry whose own commit pushed a new history entry. A validated no-op,
  a replayed response, and an agent's undo or redo never get one: they leave or revisit a cursor
  that another edit made. It shows while the document's lineage matches and its `history_cursor`
  equals the cursor that commit issued, so it can only undo that edit. Pressing it shows the
  design's tab, checks both again (showing the tab can commit an Inspector draft) and does nothing
  but say so if they no longer match; otherwise it runs the person's ordinary Undo through `SheetCanvas` (ui-plan.md UINV14); it needs no
  approval. An undone entry says so.
- Times are clock times, not "2 minutes ago", so an idle panel needs no timer (ui-plan.md UINV9).

**Approvals in the dock.** The queue, prune rules, ghosts, pre-commit checks and grants are
11.6.4's. Only where the head request is shown changes:

| Request | Dock on screen | Dock closed or giving way |
| --- | --- | --- |
| Tier 1: edit, undo, redo | Card in the dock, no scrim, no focus change | Dialog, as in 11.6.4 |
| Tier 2 and 3: write or overwrite a file, discard unsaved changes | Dialog, as in 11.6.4 (AQ16) | Dialog, as in 11.6.4 |

- One request is shown at a time, first in first out across both places, with "1 of N".
- The card shows what the dialog shows: the change in words and counts, the design's name, the
  approval id and the digest. Reject comes before Approve. Neither is a default button.
- The person can pan, zoom, select and edit while a card waits. An edit to the target design makes
  the request stale, as the live revision check already does.
- A request for a design that is not in front does not switch tabs. The card offers "Show design",
  and Approve is disabled until that design is in front, so nobody approves an edit whose ghosts
  they cannot see. The dialog keeps switching tabs. (Not in the mockup.)
- A press is bound to the coordinator's `pending_id` when it starts, as the dialog's decision is
  today, never to the `approval_id`: ids are issued per session, so two sessions can both show
  `ap-1`, and one session reuses an id for an identical waiting effect. On release the same
  `pending_id` must still be the request on screen, waiting, and approvable. The second click of a
  double-click never approves (AINV14).
- Closing the dock with a card waiting parks the request: its ghosts clear, the toggle's badge
  counts it, and no dialog opens for it. Reopening the dock shows it again. Requests behind a
  parked one wait. If the dock gives way because the window narrowed, the request parks too, and
  returning with the width shows it again.
- A parked request is still live. Cancellation, disconnect, a closed target or a changed revision
  ends it at once, with the same result as on screen, and lets the next request through; the badge
  follows. It is never approved while parked, whatever the session checkbox says.
- The session checkbox applies from the next request: turning it on does not approve the one
  waiting. It covers Tier 1 only and is cleared on detach (AQ7).
- Reject and Approve stay on screen however long the card is: its text scrolls above them.

#### 11.6.8 Names and values in the preview (DECIDED, HA6, 2026-12-26)

This adds to 11.6.3, which stays as signed at HA4: same kinds, tokens, outlines and cache rules.
It does not depend on the dock.

**Facts it starts from** (read in the code, 2026-12-26):

- `AgentGhostPart` has no designator or value, so an added part is an unnamed symbol.
- A changed value (`text_only`) outlines the part. Neither the sheet nor the dialog says what the
  value was or would be.
- `build_preview_ghost_for` skips a part whose geometry, designator and primary value are all
  unchanged. No agent operation reaches that case today, because `EditOp` sets only the designator,
  value and label text. One that set another parameter would show no mark at all.

**Rules.**

| Change | On the sheet | In the dialog or card |
| --- | --- | --- |
| Added part | Designator and value beside it, `stage/ink-secondary` | Its designator |
| Moved part | Designator at the destination, `stage/select` | "Move C1" |
| Changed designator, value or label text | `stage/select` line through the old text; new text on a `stage/select-halo` tag beside or below it | "R1 10 kΩ → 4.7 kΩ" |
| Changed parameter the sheet does not draw | The part's outline, as for a changed value | Part, parameter, old → new |
| Removed part | As 11.6.3 | "Remove XSC1" |

- The words come from the diff, never from the agent, and say what changes, not why. Names and
  values are inert text (AD14).
- Added names use ink, not `stage/snap`, which is too pale on the paper in Graphite.
- A tag takes the first free place beside, below, then above the old text, so the result does not
  depend on input order. It hides with the designator and value layers and below the `K9` text
  limit; the dialog or card still says the change.
- A long list is cut with a count of what was left out, as `diff.truncated` does now.

**The person's selection while a preview is shown.** Selection and changed parts share
`stage/select`, so a selected part can look like one the agent wants to change (owner request,
2026-12-26).

- When a request's preview appears, `OverlayView` stops drawing the selection frame and halo. The
  selection itself does not change: the Toolbox row stays highlighted, the Inspector stays on the
  part, and no `SelectionChanged` is sent.
- The outline returns when the preview clears for any reason, or when the person selects something
  while it waits, on the sheet or in the Toolbox, including the part already selected. The next
  request's preview, or reopening the dock, hides it again.
- With the dock open the person can still use the keyboard, so a command that acts on the selection
  (Delete, Rotate, Cut) also acts while the outline is hidden. An edit makes the request stale,
  which clears the preview and brings the outline back; the edit can be undone, though Cut has
  also replaced the clipboard.
- While the outline is hidden, the status bar's left text names the selection ("C2 selected", or
  "3 items selected") in place of "Ready", and assistive technology can read it. At 960 px the dock
  covers the Toolbox, so this is the only sign of what those keys act on. A passing status
  message may replace it for its usual few seconds; the selection text then returns.
- With the dialog, nothing behind it can be selected, so the outline stays hidden until it closes.

## 12. Security and trust

### 12.1 Local stdio (A1 to A3)

- The parent process is the client, running as the same OS user. There is no listener and no
  network.
- Files are limited to the `--root DIR` arguments (repeatable). Paths are canonicalised; `..`
  and symlink escapes are refused; only the RON sheet format is read, within AK2.
- Writes are staged, as a temporary file then a rename, so a failed save keeps the old file.
  Overwriting is tier 3.
- No shell, no arbitrary file read, no environment dump, no plug-ins.
- Over-limit input is refused with `limit_exceeded`, never truncated.

As built at A1.6 (`src/files.rs`, `src/approval.rs`, `src/service.rs`, 2026-11-23):

- `Roots` canonicalises every configured root directory up front in configured order
  (deduplicated; must exist and be a directory; `Roots::empty()` refuses every path with
  `path_outside_root`).
- Path screening runs lexically across both POSIX (`/`) and Windows (`\`) forms before any
  filesystem or network call (rejecting empty paths, NUL bytes, any `..` segment, colons in
  non-prefix path segments — conservative on POSIX as well as blocking Windows ADS and
  drive-relative paths — and foreign absolute, UNC, device `\\.\`, or verbatim `\\?\` prefixes
  unless a Windows prefixed path lexically starts with a configured root). Ancestors are then
  walked top-down with `symlink_metadata` and `canonicalize` so escaping or dangling symlinks,
  Windows NTFS junctions, and non-existent paths outside roots all answer `path_outside_root`
  without probing outside targets or leaking filesystem existence. Under the local same-user
  threat model, a narrow TOCTOU window remains between validation and `open`/`rename`; stored
  document paths are re-validated before every `save`.
- Relative `open` paths search configured roots in configured order (refusing an escaping link
  under any root immediately); relative `save` paths resolve under the first configured root.
  Display paths returned on the wire strip Windows' `\\?\` verbatim prefix so they round-trip
  cleanly.
- `open` enforces `MAX_FILE_BYTES` (AK2) from file metadata and via a bounded `Read::take`,
  maps `Doc::load`'s version mismatch to `unsupported_file_version` (note: because `Sheet` uses
  `deny_unknown_fields`, a future version with new fields currently surfaces as `io_error`
  until `omnia-doc` adds a typed version error), and maps corrupt files to `io_error` without
  echoing file text (AD14).
- `save` serialises in memory, enforces `MAX_FILE_BYTES` (AK2) so every saved file can be
  reopened, writes to a unique sibling `.omnia-save-<pid>-<seq>.tmp` file, calls `sync_all`,
  and renames over the target, removing the temporary file on any failure so an existing file
  stays untouched.
- `Policy::headless(roots)` implements AQ4 (tiers 0–2 allowed; tier 3 requires an echoed
  `ApprovalEcho`; tier 1 enforcement on `apply`/`apply_job`/`undo`/`redo` is wired in app mode in A4).
  Effect digests are 64-bit FxHashes (`ed-<16 hex>`, AQ10) of a domain tag, effect kind,
  `doc_id`, `revision`, and target (canonical path or `preview_id`). Pending challenges live
  per session (`ap-<n>`, capped at 64): repeating an unapproved request returns the same
  `approval_id` (AINV5); a matching echo is consumed only after the guarded operation succeeds
  so a retryable `io_error` does not burn the grant (AINV9). Closing a dirty document always
  requires `discard_unsaved: true` regardless of policy. `Policy::custom` allows explicit tier
  decisions (`Allow`, `RequireEcho`, `Deny`).

### 12.2 App-hosted channel (A4)

- A stdio MCP process bridges to the running app over a local channel: a named pipe on
  Windows; a Unix socket in `$XDG_RUNTIME_DIR` with mode 0600 on Linux. If loopback TCP is ever
  used, the bridge connects to `127.0.0.1` exactly, never a name that may resolve to `::1`.
- A fresh token per app session lives in an owner-only file. The bridge refuses a token file
  that is a symlink, not a plain file, or readable by other users, and has no fallback to a
  shared temporary directory.
- Approvals happen in the app window (AD7).

### 12.3 Network transport (A5, GATED by HA3)

Not built unless HA3 opens it. If built: Streamable HTTP bound to loopback by default;
`Origin` and `Host` validation against DNS rebinding; a bearer token from an owner-only file;
session ids that cannot be guessed; no tier 3 tools. Exposure beyond loopback also needs the
protocol's authorization flow, TLS and a threat-model review by the owner.

## 13. The agent contract

`docs/agent/omnia-agent.md` (A1.9) tells agents what the surface does, with evidence:

- Capabilities, each with an evidence tier: implemented and tested, implemented (read in
  code), planned.
- Known limitations: test-sheet format only, follow only after W2.2 (`docs/agent/sim.md`
  documents the `S4.1` simulation tools).
- What an agent must not do: drive the GUI, treat the test sheet as a product format, invent
  ids, params or symbol names, edit the only copy of a file.
- The safe loop:
  1. `omnia_capabilities`.
  2. `omnia_open` or `omnia_new`, then `omnia_inspect`; from context C2, orient with
     `omnia_context` instead.
  3. `omnia_preview` the batch; read the predicted pins and ids.
  4. `omnia_apply` with `preview_id`, `expected_revision` and `idempotency_key`.
  5. `omnia_nets` to check connectivity; from context C2, read the `circuit` delta that
     `omnia_apply` returns when asked (context-plan.md CD14).
  6. From A2, `omnia_render_svg`, and look at it.
  7. `omnia_save` to a new path; check the response; reopen and compare.

Every example in the contract is a transcript fixture that runs in CI. Counts of tools,
operations and error codes come from `omnia capabilities`, and a test fails when the document
and the catalog disagree. The contract names no other company or product (AGENTS rule 1).

## 14. Crates and APIs

Signatures are a sketch: names and shapes to build toward, not a frozen interface.

```rust
// ---- omnia-doc (A1.1) ----
impl Doc {
    /// Full copy: every arena slot (reserved ones included), index, connectivity and
    /// revision. History is empty. `fork() == self` under PartialEq.
    pub fn fork(&self) -> Doc;
}

// ---- omnia-symbols (A1.2) ----
impl SymbolLibrary {
    pub fn place_command(&self, id: SymbolId, at: Pt, orient: Orient,
                         designator: Arc<str>, value: Arc<str>) -> Command;
}

// ---- omnia-agent ----
pub const SCHEMA: &str = "omnia.agent/1";                    // AK7

// As built at A1.6 (and `jobs.rs` at A3.1). A3.2 wired the rest: `handle_cx`/`handle_in_cx`
// take a `CallContext`, `poll_job` advances a session's next job by one step, each session
// owns a `JobRegistry`, and `omnia_job_status` / `omnia_job_cancel` are available.
pub struct AgentService<H: DocHost = HeadlessHost> { /* host, policy, symbols, catalog, sessions */ }
impl<H: DocHost> AgentService<H> {
    pub fn new(host: H, policy: Policy) -> Self;             // built-in symbol library
    pub fn with_symbols(host: H, policy: Policy, symbols: Arc<SymbolLibrary>) -> Self;
    pub fn policy(&self) -> &Policy;
    pub fn catalog(&self) -> &Catalog;
    pub fn symbols(&self) -> &Arc<SymbolLibrary>;
    pub fn host(&self) -> &H;
    pub fn host_mut(&mut self) -> &mut H;                    // the host's own (a person's) edits
    pub fn open_session(&mut self) -> SessionId;
    pub fn close_session(&mut self, session: SessionId) -> bool;   // drops its documents
    pub fn doc_handle(&self, session: SessionId, doc_id: DocId) -> Option<DocHandle>;
    pub fn document(&self, session: SessionId, doc_id: DocId) -> Option<&Doc>;
    pub fn handle(&mut self, session: SessionId, req: &Request) -> Response; // envelope space
    pub fn handle_in(&mut self, session: SessionId, req: &Request, form: Form) -> Response;
}
impl AgentService<HeadlessHost> {
    pub fn headless() -> Self;                               // empty roots, AQ4 policy
    pub fn headless_with_roots(roots: Roots) -> Self;        // AQ4 policy over `roots`
}
pub struct Roots { /* canonicalised root directories */ }
pub struct Policy { /* roots, per-tier decisions (AD7, AQ4) */ }
pub enum Tier { Read = 0, Edit = 1, WriteFile = 2, Destructive = 3 }
pub enum TierDecision { Allow, RequireEcho, Deny }
pub enum GuardedEffect { Edit { .. }, WriteFile { .. }, OverwriteFile { .. }, DiscardUnsaved { .. } }
pub enum Form { Envelope, Arguments }                        // error pointer space (9.1)
pub fn in_form(response: Response, form: Form) -> Response;

pub trait DocHost {                       // headless store in A1; Entity<Doc> adapter in A4
    fn insert(&mut self, doc: Doc) -> Result<DocHandle, AgentError>;   // new; open (A1.6)
    fn remove(&mut self, h: DocHandle) -> Result<(), AgentError>;      // close
    fn doc(&self, h: DocHandle) -> Result<&Doc, AgentError>;
    fn apply(&mut self, h: DocHandle, c: Command)
        -> Result<Result<Change, CommandError>, AgentError>;           // Doc::apply
    fn undo(&mut self, h: DocHandle) -> Result<Option<Change>, AgentError>;  // Doc::undo
    fn redo(&mut self, h: DocHandle) -> Result<Option<Change>, AgentError>;  // Doc::redo
    fn gesture_active(&self, h: DocHandle) -> bool;          // headless: always false
    // An unknown handle is `document_not_found`. The approval hook
    // (`request_approval(&ApprovalRequest) -> ApprovalOutcome`) is added by the task that
    // first needs a person's approval (A4); headless tiers are decided in the service (A1.6).
}

// Built in `jobs.rs` at A3.1:
pub struct CallContext<'a> { pub cancel: &'a CancelToken, pub progress: &'a mut dyn ProgressSink }
pub trait StepJob: Send { fn step(&mut self, cx: &mut CallContext<'_>) -> Result<StepOutcome, AgentError>; }
pub struct JobRegistry { /* jobs keyed by JobId, monotonic j1..; cancel_document(DocHandle) on close */ }

pub struct Request { /* private: built only by decoding (9.1) */ }
impl Request {
    pub fn new(op: Operation, idempotency_key: Option<String>) -> Result<Request, AgentError>;
    pub fn from_slice(bytes: &[u8]) -> Result<Request, AgentError>;            // envelope
    pub fn from_arguments(op: OpName, bytes: &[u8]) -> Result<Request, AgentError>; // MCP
    pub fn op(&self) -> &Operation;
    pub fn idempotency_key(&self) -> Option<&str>;
    pub fn to_json(&self) -> String;
    pub fn to_arguments(&self) -> String;
}
pub enum Operation { Capabilities, New, Open(OpenArgs), Close(CloseArgs), Inspect(InspectArgs),
                     Query(QueryArgs), Nets(NetsArgs), Validate(EditArgs), Preview(EditArgs),
                     Apply(ApplyArgs), ApplyJob(EditArgs), Undo(RevArgs), Redo(RevArgs), Save(SaveArgs),
                     RequestStatus(KeyArgs), Route(RouteArgs), Snap(SnapArgs), Hit(HitArgs),
                     RenderSvg(RenderSvgArgs), JobStatus(JobArgs), JobCancel(JobArgs) }
pub struct Response { /* private: schema, doc_id, revision, outcome, warnings */ }
impl Response {
    pub fn new(doc_id: Option<DocId>, revision: Option<u64>,
               outcome: Result<Output, AgentError>) -> Result<Response, InvalidResponse>;
    pub fn with_warnings(self, warnings: Vec<Warning>) -> Response;
    pub fn from_slice(op: OpName, bytes: &[u8]) -> Result<Response, serde_json::Error>;
    pub fn schema(&self) -> &'static str;
    pub fn doc_id(&self) -> Option<DocId>;
    pub fn revision(&self) -> Option<u64>;
    pub fn outcome(&self) -> &Result<Output, AgentError>;
    pub fn warnings(&self) -> &[Warning];
    pub fn to_json(&self) -> String;
}
pub enum RequestStatus { NotRun, Applied(StoredResponse), Failed { error: AgentError } }
impl StoredResponse {                     // a success of a keyed operation, checked
    pub fn new(op: OpName, revision: u64, response: Response)
        -> Result<StoredResponse, InvalidResponse>;
}
```

Files:

```
crates/omnia-agent/
  Cargo.toml        omnia-doc, omnia-symbols, omnia-theme (A2.4), serde, serde_json, rustc-hash
                    (rustc-hash from A1.5)
  schema/           committed JSON Schemas (AINV11)
  src/lib.rs        module lines, SCHEMA
  src/schema/       DTOs, id/point/orient codecs                     (A1.3)
  src/error.rs      codes, CommandError mapping                      (A1.3)
  src/catalog.rs    capabilities = dispatch table                    (A1.3)
  src/read.rs       summary, items, query modes, nets                (A1.4)
  src/service.rs    sessions, revisions, idempotency                 (A1.5)
  src/ops.rs        operation -> Command                             (A1.5)
  src/preview.rs    fork + apply                                     (A1.5)
  src/diff.rs       change-bounded diff                              (A1.5)
  src/host.rs       DocHost, headless store                          (A1.5)
  src/files.rs      roots, staged writes                             (A1.6)
  src/approval.rs   tiers, digests, grants                           (A1.6)
  src/plan_tools.rs route, snap, hit                                 (A2.1)
  src/render.rs     SVG render                                       (A2.4)
  src/jobs.rs       job model                                        (A3.1)
crates/omnia-cli/
  Cargo.toml        omnia-agent, serde_json
  src/main.rs       argument parsing, written by hand                (A1.7)
  src/call.rs       one-shot request                                 (A1.7)
  src/jsonl.rs      JSON-lines session                               (A1.7)
  src/mcp.rs        MCP over stdio                                   (A1.8)
  tests/transcripts/ exact request/response fixtures                 (A1.8)
docs/agent/         the contract, evidence, changes                  (A1.9)
```

Command line:

| Command | What it does |
| --- | --- |
| `omnia capabilities` | Prints the catalog |
| `omnia schema [NAME]` | Prints a JSON Schema |
| `omnia call --root DIR '<request>'` | One request, one response; exit 0 success, 1 tool error, 2 usage error |
| `omnia serve --root DIR` | JSON-lines session on stdin and stdout |
| `omnia mcp --root DIR` | MCP server on stdio |
| `omnia version` | Prints `omnia <version>` (also `--version`, `-V`; added for release archives, `docs/release-plan.md`) |

As built at A1.7: `--root DIR` (or `--root=DIR`) is repeatable, and a root that does not exist
or is not a directory is a usage error; with no root every path is `path_outside_root`.
`omnia capabilities` prints the `result` of a `capabilities` request, byte for byte. `omnia
schema` without a name lists the published names, one per line; `omnia schema NAME` (a `.json`
suffix is accepted) prints the committed file's bytes, and an unknown name is a usage error.
`omnia call ... -` reads the request from standard input; `--` ends the options, so a request
that starts with `-` is written `omnia call -- REQUEST`. Exit codes: 0 success; 1 a tool
error, or an I/O failure on the standard streams; 2 a usage error. `serve` exits 0 at the end
of its input. Standard output carries only results; usage errors and diagnostics go to
standard error. `help` prints the usage. `omnia mcp` is A1.8's.

## 15. Dependencies and risks

No new dependency for A1 to A3. `serde`, `serde_json` and `rustc-hash` are already in
`Cargo.lock` and in canvas plan section 10, which A0.1 updated with the agent crates' use. A
dependency not listed there needs its licence logged before it is added (AGENTS.md). A6.1 names
`chrono` (MIT or Apache-2.0) in `omnia-app` for local clock times; GPUI already brought it in, so
`Cargo.lock` gains no crate.

| Risk | Mitigation | Early test |
| --- | --- | --- |
| The protocol changes between revisions | Pin and negotiate (AK1); one adapter file; transcript tests | A1.8 |
| A fork doubles the document's memory for a moment | Measure against B9 (AB2, AB3); in the app take forks off the paint path | A1.1, A1.10 |
| Agent edits disturb a gesture or a frame | Gesture refusal (AINV13); work between frames; AB3 on the reference machine | A4.2, A4.5 |
| The plan sketch drifts from the code | Schema follows the code; new fields only as their wiring tasks merge | A2.2, A2.3 |
| The contract drifts from the code | Generated counts; transcript fixtures in CI (AINV11) | A1.9 |
| Document text steers the model | AD14; typed fields only | A1.8 |
| An agent damages the user's only copy | Tier 3 for overwrites; staged writes; the contract's safe loop | A1.6 |

## 16. Open questions

Each has a default. Build to the default; the owner's answer replaces it here.

| ID | Question | Default | Answer (2026-11-20) |
| --- | --- | --- | --- |
| AQ1 | Hand-written JSON-RPC over stdio, or an MCP SDK crate (which pulls in an async runtime)? | Hand-written. Revisit at A5. | Default kept: hand-written. The stateless era (10.5) needs no async runtime either. |
| AQ2 | Which protocol revisions are pinned (AK1)? | The newest stable revision at A0.2, down to 2025-06-18 | **Answered:** both eras, 2026-07-28 down to 2025-06-18, as pinned in AK1 and 10.5. Chosen over handshake-only and stateless-only. |
| AQ3 | Adopt a crate that generates JSON Schemas from types? | No: a hand-written schema module and a no-diff test | Default kept. |
| AQ4 | Headless approval policy | Tier 1 allowed; tier 2 inside roots allowed; tier 3 needs the echoed digest | Default kept. |
| AQ5 | Id string format | `part:3`, `wire:7`, `label:2` | Default kept. |
| AQ6 | Units besides nanometres? | Nanometres only; capabilities report `grid_nm` | Default kept. |
| AQ7 | In app mode, does every agent edit need the person's approval? | Yes, per request, until the person turns on "approve undoable edits for this session" | Default kept. |
| AQ8 | AGENTS rule 1 and the protocol's name | Name MCP as an open protocol standard; name no vendor or product | Default kept. |
| AQ9 | Crate split | `omnia-agent` (library) and `omnia-cli` (binary `omnia`) | Default kept. |
| AQ10 | Preview and approval hash | FxHash locally; SHA-256 (new dependency, licence review) only if A5 is built | Default kept. |
| AQ11 | Idempotency retention | AK5 entries per session, in memory, not persisted | Default kept. |
| AQ12 | File format for agents | RON v5/v4/v3 test sheets (`version: 5` when any live label is global, `version: 4` when all labels are local and `ext` is present, `version: 3` otherwise; v2 read by migration; `PK9`, `PD8`, `EK7`, `EQ3`), labelled as not a product format, until a file plan exists | Default kept (updated for RON v3 in `P2.3`, `XD1`, RON v4 in `E2.1`, and RON v5 for global labels). `docs/file-format-proposal.md` now exists but is a proposal; agents move to the product format only when that proposal is decided and a task adds it to the schema. |
| AQ13 | Build a network transport? | No (HA3) | Default kept: no. HA3 still decides it before any A5 work. |
| AQ14 | May A1.1 change `omnia-doc` while T2.8 (`blocked`) lists the crate as owned? | Yes: A1.1 touches `fork` and `Clone` derives only, disjoint from T2.8's open measurement | Default kept. Moot since T2.8 is `done`: no other task now lists all of `omnia-doc` as owned. |
| AQ15 | Map jobs onto the experimental core Tasks of 2025-11-25, or the 2026-07-28 tasks extension? | No: job tools in every era (11.5) | **Answered (owner-delegated):** default adopted. One path in every era; Tasks are experimental in 2025-11-25 and only an optional extension in 2026-07-28. Revisit if a pinned revision makes tasks core and stable. |
| AQ16 | Which approvals move into the Agent dock (AD15)? | Tier 1 only. Overwriting a file and discarding changes cannot be undone, so they keep the blocking dialog, and so does writing a new file. | 2026-12-26, owner: approved AD15 at HA6; default kept. |
| AQ17 | Does Disconnect also stop that client from attaching again? | No. It ends the session. A client the person does not want is removed in that client's settings. | Default kept at HA6, 2026-12-26. |
| AQ18 | May an attached agent open and save files, which needs a way to choose folders? | No change: no roots in app mode, so the agent works on designs the person has open and the person saves. | Default kept at HA6, 2026-12-26. |
| AQ19 | Does A4.6, the way to turn auto-approve off, go in before the `0.1.0` tag despite the `UQ17` freeze? | No, after the tag. It adds one menu item. | 2026-12-26, owner: **yes, before the tag**. An exception to the `UQ17` freeze for A4.6 only. |

HA1 was held on 2026-11-20: the owner delegated it to the agent, asked only AQ2 (because
the newest revision changed what the default meant), and kept every other default. AQ15 was
added after HA1, when review found that 2025-11-25 has experimental core Tasks; the owner
delegated it the same day.

## 17. Changes to other files

**Applied 2026-11-17 by A0.1.**

| Where | Change |
| --- | --- |
| AGENTS.md, sources of truth | `mcp-plan.md` beside the plans, `mcp-roadmap.md` beside the roadmaps; `A`-prefixed ids live in the agent files |
| ROADMAP.md | Links the agent plan and roadmap |
| canvas-roadmap.md, Lanes | Row `agent` |
| canvas-plan.md section 10 | `serde_json` and `rustc-hash` use extended to the agent crates |
