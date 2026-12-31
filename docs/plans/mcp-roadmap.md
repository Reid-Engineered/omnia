# Agent control: roadmap for agents

The task list for the agent surface. The reference for every `A`-prefixed id used here (`AB`,
`AK`, `AD`, `AINV`, `ATC`, `AQ`, `HA`) is [mcp-plan.md](mcp-plan.md). Ids without an `A` are in
the canvas and wiring files.

This roadmap runs beside the canvas and wiring roadmaps. Most of milestones A1 to A3 touch only
the new `agent` lane; the table under "Where each task fits" says which tasks wait for canvas or
wiring work.

## How to work a task

The same steps as the canvas roadmap: pick a `todo` task whose dependencies are `done`, mark it
`doing`, read what **Read** names, do **Do** inside **Owns**, run the checks, mark it `done`
and add a log entry at the end of this file.

Statuses: `todo`, `doing`, `done`, `blocked (reason)`, `needs-human`.

## Rules

Canvas roadmap rules 1 to 12 and wiring roadmap rules 13 to 16 all apply, with branch names
`task/<id>-<slug>`, for example `task/A1.1-doc-fork`. Three more:

17. **Commands only.** Agent code edits a document only through `Doc::apply`, `undo` and
    `redo` (AD2, AINV1). If a task seems to need another mutator, stop and log it.
18. **The agent surface never touches the project process.** No tool, command or fixture
    edits plans, roadmaps or measurements, runs a gate or answers a checkpoint (AD10).
19. **Keep three plans true.** A task that changes a constant, decision or signature updates
    mcp-plan.md in the same pull request, and the canvas or wiring plan too if section 17 of
    mcp-plan.md lists the change.

## Standard checks

As in AGENTS.md: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`,
`cargo test --workspace`, `cargo deny check`.

## Milestones

| # | Delivers | Gate task | Gated |
| --- | --- | --- | --- |
| A0 | mcp-plan.md and this roadmap; owner decisions; all plans consistent | A0.2 | HA1 |
| A1 | Headless read, validate, preview, apply, undo, open and save over MCP and the command line | A1.10 | AB1, AB2, AINV1 to AINV12, HA2 |
| A2 | Planner-backed tools; follow and delete-with-wires parity; SVG render | A2.5 | — |
| A3 | Jobs, progress, cancellation, subscriptions | A3.4 | — |
| A4 | App-hosted mode: shared document, in-app approval | A4.5 | AB3, AINV13, HA4, HA5 |
| A5 | Network transport | — | GATED (HA3) |
| A6 | Agent dock with sessions, activity and edit approvals (AD15, ui-plan.md UD25) | A6.5 | HA6 (signed 2026-12-26); AB3 with the dock open; AINV14 to AINV16; HA7 |

## Where each task fits

| Agent task | Waits for (canvas, wiring) | Can start |
| --- | --- | --- |
| A0.1, A0.2 | nothing | now |
| A1.1 to A1.10 | nothing beyond HA1 | after HA1 |
| A2.1, A2.4 | nothing (W1.3 and W1.5 are done) | after A1.10 |
| A2.2 | W2.2 | after W2.2 |
| A2.3 | W3.5 | after W3.5 |
| A3.x | nothing | after A1.10 |
| A4.1 | T4.3, T5.2 | after T5.2 |
| A4.3 | T5.3 | after T5.3 |
| A4.6 | nothing | done, before the `0.1.0` tag (AQ19) |
| A6.1, A6.2, A6.6 | nothing in canvas or wiring | after U7.2 and U7.3; the `0.1.0` hold was lifted 2026-12-27 (ui-plan.md UQ31) |
| A6.3 | ui-roadmap.md U8.5 | after U8.5 |

## Dependency overview

```
A0.1 -> A0.2 [HA1]
HA1 -> A1.1 (doc), A1.2 (assets), A1.3 (agent)
A1.3 -> A1.4
A1.1 + A1.2 + A1.4 -> A1.5 -> A1.6 -> A1.7 -> A1.8 -> A1.9 -> A1.10 [HA2]
A1.10 -> A2.1, A2.4       W2.2 + A1.10 -> A2.2       W3.5 + A1.10 -> A2.3
A2.1 + A2.2 + A2.3 + A2.4 -> A2.5
A1.10 -> A3.1 -> A3.2 -> A3.3 -> A3.4
T4.3 + T5.2 + A3.4 -> A4.1 [HA4] -> A4.2 -> A4.3 (+T5.3), A4.4 -> A4.5 [HA5]
HA3 -> A5 (not planned in tasks until HA3 opens it)
A4.5 -> A4.6
A6.0 [HA6] + A4.6 -> A6.1 -> A6.2 -> U8.5 (ui) ; A6.1 -> A6.6 ; U8.5 + A6.6 -> A6.3 -> A6.4, A6.5 [HA7]
```

The `doc` task A1.1 and the `assets` task A1.2 have no UI framework dependency and can run
beside the wiring `doc` lane, but neither may touch `command.rs`, which W2.2, W3.2 and W3.5
own in turn.

## Human checkpoints

| ID | When | What the owner does |
| --- | --- | --- |
| HA1 | A0.2 | Answers AQ1 to AQ14 or keeps their defaults; turns AD1 to AD14 from PROPOSED to DECIDED or amends them. Milestone A1 does not start before HA1. |
| HA2 | A1.10 | Runs the mcp-plan.md section 13 loop from an MCP client of their choice on a throwaway sheet and records the transcript. About half an hour. |
| HA3 | Before any A5 work | Decides whether a network transport is built, and its exposure. |
| HA4 | A4.1 | Approves the in-app approval dialog and the agent-preview ghosts. **Approved 2026-12-07** (all five §11.6.6 defaults accepted). |
| HA5 | A4.5 | Runs the AB3 campaign on the reference machine (canvas plan section 2.1). **Certified 2026-12-08** on Orion (`pass`, all 40 runs). |
| HA6 | A6.0 | Approves, changes or declines AD15 with mcp-plan.md 11.6.7, which amend HA4, and separately 11.6.8, which adds to it; and answers AQ16 to AQ19 or leaves their defaults. Same sitting as UH6 (ui-roadmap.md). **Approved 2026-12-26**: AD15 and 11.6.8; AQ19 yes, other defaults kept. |
| HA7 | A6.5 | Runs the AB3 campaign with the Agent dock open on the reference machine. |

---

## Milestone A0: plan and decisions

### A0.1 Agent plan and roadmap · done
- Lane: agent · Depends: none · Read: AGENTS.md; canvas-plan.md sections 5 to 10; wiring-plan.md section 10
- Owns: mcp-plan.md, mcp-roadmap.md; AGENTS.md (sources of truth); ROADMAP.md (links);
  canvas-roadmap.md (Lanes row `agent`); canvas-plan.md section 10 (use column)
- Do: write both files; apply mcp-plan.md section 17; scan for names of other companies and
  their products (AGENTS rule 1).
- Done when: every `A`-prefixed id is defined once and every reference resolves; no statement
  contradicts a `D`, `WD`, `INV` or `WINV`; the rule-1 scan is logged.

### A0.2 Owner decisions · done → HA1
- Lane: any · Depends: A0.1 · Read: mcp-plan.md sections 6 and 16
- Owns: mcp-plan.md sections 4 (AK1), 6 and 16
- Do: set this task to `needs-human`. The owner answers AQ1 to AQ14 and reviews AD1 to AD14.
  Record each answer with its date, the way canvas Q4 was recorded. Pin AK1 from the published
  protocol specification.
- Done when: every AQ has an answer or a kept default; every AD is DECIDED or amended; AK1
  lists the pinned revisions.

## Milestone A1: headless read, preview, apply, undo

### A1.1 Doc::fork · done
- Lane: doc · Depends: A0.2 · Read: D2, D8, INV4, INV10, AD3, AQ14
- Owns: `Doc::fork` in `crates/omnia-doc/src/doc.rs`; `Clone` derives in `arena.rs`,
  `points.rs`, `index.rs`, `connectivity.rs`; `crates/omnia-bench/benches/fork.rs` and its
  `[[bench]]` entry; `docs/measurements/A1.1.md` and `docs/measurements/A1.1/` (widened
  2026-11-20 by owner-delegated decision: the done-when bench needs them)
- Do: `pub fn fork(&self) -> Doc`: every arena slot (reserved ones included), the index, the
  connectivity and the revision; empty history.
- Done when: a property test over the T5.1 random command generator shows `fork == original`
  (PartialEq), and that applying the same command to both gives equal `Change`s, `PartialEq`
  documents and INV10; a criterion bench records fork time and size on `10k` (non-reference
  machine, labelled).

### A1.2 Place-part helper · done
- Lane: assets · Depends: A0.2 · Read: K2, K7, AD11, canvas-plan.md section 9 (`PlacePart`)
- Owns: `crates/omnia-symbols/src/lib.rs` (`SymbolLibrary::place_command`)
- Do: build `Command::PlacePart` from a `SymbolId`, position, orientation, designator and
  value, with local pins and bounds from the `SymbolDef`. Log for T5.3 that the place tool
  should call it.
- Done when: for every built-in symbol under all 8 orientations, applying the command gives the
  world pins `Doc::pins` reports, equal to the `SymbolDef` pins transformed by `Orient::apply`.

### A1.3 Agent crate, schema, errors, catalog · done
- Lane: agent · Depends: A0.2 · Read: mcp-plan.md sections 4, 6, 9 and 14; AINV8, AINV10, AINV11
- Owns: `crates/omnia-agent/` (`Cargo.toml`, `src/lib.rs`, `src/schema/`, `src/error.rs`,
  `src/catalog.rs`, `schema/`); the crate-list line of the INV12 test in `xtask/src/main.rs`
- Do: DTOs that reject unknown fields; the operation union; id, point and orientation codecs;
  error codes with the exhaustive `CommandError` mapping; the catalog; the schema module and
  the committed JSON Schemas.
- Done when: AINV8 (the INV12 test covers the new crates), AINV10 and AINV11 pass; property
  tests round-trip every DTO through JSON.

### A1.4 Read projections · done
- Lane: agent · Depends: A1.3 · Read: D3, WD8, AD8, AINV5
- Owns: `crates/omnia-agent/src/read.rs`
- Do: summary; items paged in id order; query modes over `Doc::query`, `query_within` and
  `query_touching`; canonical nets; symbols.
- Done when: nets equal a brute-force partition of pins, wires and labels; a sheet rebuilt in
  reverse insertion order gives byte-identical output up to the id mapping (AINV5);
  ATC-read-01 and ATC-net-01 pass.

### A1.5 Service core · done
- Lane: agent · Depends: A1.1, A1.2, A1.4 · Read: mcp-plan.md section 11; INV4; AD2 to AD5; AINV1 to AINV7
- Owns: `crates/omnia-agent/src/{service.rs, ops.rs, preview.rs, diff.rs, host.rs}`
- Do: sessions; the headless `DocHost`; operation-to-`Command` conversion; fork preview; the
  dirty-bounded diff; `expected_revision`; `preview_id`; the idempotency cache;
  `request_status`; revision-checked undo and redo.
- Done when: property tests over random sheets and random operation batches pass for AINV2,
  AINV3, AINV4, AINV6 and AINV7; a grep test shows `omnia-agent` calls no `Doc` mutator but
  `apply`, `undo` and `redo` (AINV1); ATC-edit-01 to ATC-edit-06 pass.

### A1.6 Files, roots and approvals · done
- Lane: agent · Depends: A1.5 · Read: mcp-plan.md section 12.1; AD7; AINV9, AINV12
- Owns: `crates/omnia-agent/src/{files.rs, approval.rs, service.rs}`
- Do: root canonicalisation; RON v2 open within AK2; staged save; the tier policy; effect
  digests.
- Done when: the AINV12 property test passes with `..`, absolute paths and symlinks, in both
  Windows and POSIX forms; AINV9 holds for overwriting and for discarding unsaved changes;
  ATC-save-01 and ATC-path-01 pass; a write that fails half-way keeps the old file.

### A1.7 Command line · done
- Lane: agent · Depends: A1.6 · Read: mcp-plan.md sections 9.1 and 14
- Owns: `crates/omnia-cli/` (`Cargo.toml`, `src/main.rs`, `src/call.rs`, `src/jsonl.rs`);
  the INV12 crate-list line in `xtask/src/main.rs` (adds `omnia-cli`, per the A1.3 handoff)
- Do: `omnia capabilities`, `omnia schema`, `omnia call`, `omnia serve`; exit codes 0, 1, 2;
  logs to stderr only.
- Done when: transcript tests show the same request gives byte-identical results through
  `call` and `serve`.

### A1.8 MCP over stdio · done
- Lane: agent · Depends: A1.7 · Read: mcp-plan.md section 10; AK1; AQ1
- Owns: `crates/omnia-cli/src/mcp.rs`, `crates/omnia-cli/tests/transcripts/`
- Do: both protocol eras per mcp-plan.md section 10.5 (amended at A0.2): Omnia's one-era-per-
  process selection on the first valid request; `initialize` and `ping` for the handshake era;
  per-request `_meta` revision and client capabilities, `server/discover`, caching hints and
  `UnsupportedProtocolVersionError` for the stateless era; `tools/list`
  with input and output schemas and annotations; `tools/call` with `structuredContent` and a
  text block; resources (list, read, and subscribe in each era's form); prompts; logging;
  `notifications/cancelled`. Read the pinned specification pages first.
- Done when: ATC-mcp-01 and ATC-mcp-02 pass as exact transcripts on the CI runner; the
  prompts each have a fixture.

### A1.9 Agent contract and evidence · done
- Lane: agent · Depends: A1.8 · Read: mcp-plan.md section 13; AGENTS rule 1
- Owns: `docs/agent/omnia-agent.md`, `docs/agent/evidence.md`, `docs/agent/CHANGES.md`,
  `crates/omnia-cli/tests/contract.rs`
- Do: write the contract; point every example at a transcript fixture; take counts from the
  catalog.
- Done when: a test fails if a documented tool, operation or error code is missing from the
  catalog, or the reverse; the rule-1 scan passes.

### A1.10 Gate: milestone A1 · done → HA2
- Lane: bench · Depends: A1.9
- Owns: `crates/omnia-bench/Cargo.toml` (`agent` bench entry and `agent-mem-probe` feature),
  `crates/omnia-bench/benches/agent.rs`, `docs/measurements/A1.10.md`, `docs/measurements/A1.10/`
- Do: run and record:

  | Budget | Command | Pass |
  | --- | --- | --- |
  | AB1 | `inspect` summary on `10k` | p99 < 5 ms |
  | AB2 | `preview` of a 100-part `Move` on `10k` | p99 < 25 ms; extra memory recorded against B9 |

  Then every AINV test of milestone A1 at 10× the default case count. Then set `needs-human`
  for HA2.
- Done when: AB1 and AB2 pass on the reference machine (otherwise record and leave
  `needs-human`); the HA2 transcript is in the log.

## Milestone A2: planner-backed tools and parity

### A2.1 Route, snap and hit tools · done
- Lane: agent · Depends: A1.10 · Read: WD4, WD5, WINV10
- Owns: `crates/omnia-agent/src/plan_tools.rs`
- Do: `omnia_route`, `omnia_snap`, `omnia_hit` over `omnia_doc::route`, `snap` and `hit_test`.
- Done when: results equal direct calls on the same document; WINV10 holds for every returned
  route.

### A2.2 Follow on move and reorient · done
- Lane: agent · Depends: W2.2, A1.10 · Read: WD3, WK3, WK10
- Owns: `crates/omnia-agent/src/ops.rs` (the `invert_follow` field), the schema files
- Do: `invert_follow` on `move` and `reorient`, built into a `FollowPolicy` from the session's
  `WiringPrefs`; `follow_no_route` with its `Blocker`.
- Done when: TC-move-01 to TC-move-05 pass through the agent surface with the same documents
  the canvas commands give.

### A2.3 Delete with wires · done
- Lane: agent · Depends: W3.5, A1.10 · Read: WD10
- Owns: `crates/omnia-agent/src/ops.rs` (the `with_wires` field), the schema files
- Done when: TC-del-01 to TC-del-03 pass through the agent surface.

### A2.4 SVG render · done
- Lane: agent · Depends: A1.10 · Read: INV6, K5 to K8
- Owns: `crates/omnia-agent/src/render.rs`
- Do: `omnia_render_svg` from `SymbolArt::write_svg`, wires and labels, with colours from
  `omnia-theme` tokens only.
- Done when: output is byte-identical across runs; a golden SVG test passes in both themes; a
  colour-literal scan of `render.rs` finds none.

### A2.5 Gate: milestone A2 · done
- Lane: bench · Depends: A2.1, A2.2, A2.3, A2.4 · Read: A1.10; AB1, AB2, AINV1–AINV12; canvas plan §2.1
- Owns: `docs/measurements/A2.5.md`, `docs/measurements/A2.5/`
- Do: the A1.10 table again; every AINV test at 10× the default case count.
- Done when: all pass on the reference machine; otherwise record and set `needs-human`.

## Milestone A3: jobs

### A3.1 Job model · done
- Lane: agent · Depends: A1.10 · Read: mcp-plan.md section 11.5; D8
- Owns: `crates/omnia-agent/src/jobs.rs`
- Done when: cancelling at every step leaves the document `==`; a commit after a revision
  change is refused with `stale_revision`; every terminal state is reached in a test.

### A3.2 Progress, cancellation and subscriptions over MCP · done
- Lane: agent · Depends: A3.1 · Read: mcp-plan.md section 10.4
- Owns: `crates/omnia-cli/src/mcp.rs` (jobs and subscriptions)
- Done when: transcript tests cover progress, cancellation and resource-updated notifications,
  in both protocol eras (`resources/subscribe` and `subscriptions/listen`, section 10.5). An
  AQ15 assertion for each AK1 revision: no `capabilities.tasks` in the 2025-11-25 or 2025-06-18
  `initialize` result, and no `io.modelcontextprotocol/tasks` extension in 2026-07-28's
  `server/discover`.

### A3.3 First long job: large atomic batch · done
- Lane: agent · Depends: A3.2 · Read: mcp-plan.md sections 9, 10.4, 11.5; AD2, AD4, AD5, AD8, AQ15
- Owns: `crates/omnia-agent/src/{batch.rs,lib.rs,service.rs,catalog.rs,jobs.rs,schema/}`, `crates/omnia-agent/schema/`, `crates/omnia-agent/proptest-regressions/schema/tests.txt`, `crates/omnia-cli/tests/transcripts/`, `crates/omnia-cli/src/{mcp.rs,jsonl.rs,main.rs}` (batch transcript tests and JSON-lines job driver), `docs/agent/omnia-agent.md`; plan and roadmap alignment
- Done when: progress never decreases; cancelling before the commit leaves the document `==`.

### A3.4 Gate: milestone A3 · done
- Lane: bench · Depends: A3.3
- Done when: the A1.10 table and every AINV test at 10× pass on the reference machine;
  otherwise record and set `needs-human`.

## Milestone A4: app-hosted mode

### A4.1 App host design · done (HA4 approved 2026-12-07)
- Lane: canvas · Depends: T4.3, T5.2, A3.4 · Read: mcp-plan.md sections 11.6 and 12.2; D7, D8, INV5, INV11
- Owns: mcp-plan.md section 11.6
- Do: specify the approval dialog, the agent ghosts and the gesture rule; set `needs-human`.
- Done when: the owner has approved the design at HA4.

### A4.2 App host and gesture gate · done
- Lane: canvas · Depends: A4.1
- Owns: `crates/omnia-app/src/agent_host.rs`
- Done when: AINV13 passes as a simulated-input test: a mutation during a drag is refused with
  `user_gesture_in_progress` and the revision does not change.

### A4.3 Agent ghosts and approval dialog · done
- Lane: canvas · Depends: A4.2, T5.3
- Owns: `crates/omnia-canvas/src/overlay/agent.rs`, `crates/omnia-app/src/approval.rs`
- Done when: the INV11 paint counter does not move while ghosts change; goldens exist in both
  themes (Windows).

### A4.4 Local channel bridge · done
- Lane: agent · Depends: A4.2
- Owns: `crates/omnia-cli/src/bridge.rs`, `crates/omnia-app/src/agent_ipc.rs`
- Done when: tests show the bridge refuses a token file that is a symlink, not a plain file or
  readable by others, with no fallback path.

### A4.5 Gate: milestone A4 · done → HA5
- Lane: bench · Depends: A4.3, A4.4
- Owns: the `--agent-load` option of `bench run`, `docs/measurements/A4.5.md`
- Do: prepare the AB3 campaign as one command and set `needs-human` for HA5.
- Done when: B3, B5 and B9 under agent load are recorded from the reference machine by the
  owner; a miss is recorded as a miss.

### A4.6 Turn auto-approve off · done
- Lane: canvas · Depends: A4.5 · Read: mcp-plan.md 11.6.4, AQ7, AQ19; ui-plan.md UD3, UINV3, UINV5
- Owns: `crates/omnia-app/src/approval.rs`, `actions.rs` (one Tools menu item and `CommandState`'s
  new flag), `shell.rs` (the action's handler beside Preferences, and the flag's feed: `Shell`
  holds the `AgentHost` handle and already writes `CommandState`), and the UINV3 walk in
  `tests/focus.rs`, which must reach every registry action
- Do: AQ7 says auto-approve is revocable anytime, but the checkbox is only on the dialog it
  suppresses, so detaching is the only way out. Add Tools > "Ask Before Agent Edits", enabled only
  while a session has auto-approve on; it clears the flag for every session. It cannot turn
  auto-approve on. The enabled state follows approval, clearing and detach. Correct 11.6.4.
- Order: U7.2 (#393) also edits `shell.rs` and is held until after the tag (UQ28), so A4.6 merges
  first and U7.2 updates from `main`.
- Done when: a simulated-input test turns auto-approve on in the dialog, sees the next edit apply
  without one, chooses the menu item, and sees the edit after that ask again; with two sessions on,
  one choice clears both; the item disables when the last such session detaches; an edit already in
  its commit step finishes once; the item is disabled with no session (UINV5); any `0.1.0` golden
  that shows the open Tools menu is listed for recapture (RC3).

## Milestone A6: Agent dock

The owner approved AD15 and 11.6.8 at HA6 on 2026-12-26. Building starts after U7.2 and
U7.3; the owner lifted the `0.1.0` hold on 2026-12-27 (ui-plan.md UQ31). A6.1, A6.6 and A6.3 all edit `approval.rs`, so they run in that
order. The layout tasks are ui-roadmap.md milestone U8.

### A6.0 Owner review of the Agent dock · done → HA6 signed 2026-12-26
- Lane: any · Depends: none · Read: AD15, mcp-plan.md 11.6.7 and 11.6.8, AQ16 to AQ19, ui-plan.md UD25, the
  mockup `design/omnia-stacked-bars-agent.html`
- Owns: mcp-plan.md sections 6, 11.6 and 16; this milestone
- Do: the owner reviews at HA6. Record each answer with its date; an approved AD15 turns DECIDED
  and 11.6.6 notes which items it amended.
- Done when: AD15 and 11.6.8 each have a dated answer and AQ16 to AQ19 an answer or a kept default.

### A6.1 Session view and activity log · done
- Lane: canvas · Depends: A6.0, A4.6 · Read: 11.6.7, AD8, AD14, AK9, AINV15; ui-plan.md UINV9
- Owns: `crates/omnia-app/src/agent_activity.rs` (new), `agent_host.rs`, the outcome hooks in
  `approval.rs`, and in `agent_ipc.rs` only passing the client kind on at attach
- Do: build the read-only session view and the bounded log, fed where requests, jobs, approvals,
  attaches and detaches finish. The handshake checks the client kind (`mcp`, `serve`, `call`) and
  then drops it; carry it into `open_attached_session`. For each commit that pushed a history
  entry, record the cursor it issued and the lineage. No drawing.
- Done when: tests cover one entry per outcome, joined reads, the 200-entry limit and two sessions
  at once; the session view reports each client kind; Undo is offered only for the edit the
  document's cursor rests on, including after the person's own edit, undo and redo, and is checked
  again after a draft commit (ATC-panel-09 on the log's data; U8.5 runs it on the button);
  responses are byte-identical with the log on or off (AINV5, AINV15); labels with control characters or very long names stay inert and bounded.

### A6.2 Client name and Disconnect · done
- Lane: agent · Depends: A6.1 · Read: 11.6.5, 11.6.7, 10.5, AQ17, AD14
- Owns: `crates/omnia-cli/src/{bridge,mcp}.rs`, `crates/omnia-app/src/agent_ipc.rs`,
  `AgentHost`'s disconnect call in `agent_host.rs`
- Do: add `features` to `welcome`, the `client_info` message, and `shutdown` with a reason. First
  check that a released bridge accepts a `welcome` and a `shutdown` with an extra field; if not,
  log it and stop. In the stateless era the name comes from the first request that carries it.
- Done when: tests cover a new bridge with an old app and an old bridge with a new app (both work,
  no name), a missing, empty, oversized and control-character name, a second `client_info`
  (ignored), and ATC-panel-06 by calling the host's disconnect (U8.5 runs it on the button); the
  token checks of A4.4 are unchanged.

### A6.3 Edit approvals in the dock · todo
- Lane: canvas · Depends: A6.2, A6.6, ui-roadmap.md U8.5 · Read: AD15, 11.6.4, 11.6.7, AINV9, AINV13,
  AINV14, AQ16; ui-plan.md UD25, UINV13, UINV14
- Owns: `crates/omnia-app/src/approval.rs`, the request card in `panels/agent.rs`,
  `crates/omnia-app/tests/agent_approval_golden.rs` (cases only)
- Do: let the coordinator show the head request as a card or a dialog. Share the request's text
  between both. Add parking, "Show design" and press binding.
- Done when: ATC-panel-01 to ATC-panel-05, ATC-panel-07, ATC-panel-08, ATC-diff-05 and ATC-diff-06
  pass as simulated-input tests; AINV14 is tested with a double-click, a press held across a queue
  change (ATC-panel-07), and keyboard repeat; Tier 2 and 3 still open
  the dialog with the dock open; every existing approval test passes unchanged with the dock
  closed; showing, parking and clearing a card paints `SheetView` 0 times (INV11).

### A6.4 Setup and contract documents · todo
- Lane: agent · Depends: A6.3 · Read: mcp-plan.md 13, 11.6.7, AQ18
- Owns: `docs/agent/omnia-agent.md`, `docs/agent/evidence.md`, README.md (command-line section)
- Do: document `--attach`, which neither file covers today: where `omnia` is in each package, what
  an attached agent can and cannot do (no file open or save), how approvals look to the agent, and
  that a person's edit makes a waiting request stale.
- Done when: the commands are run from a packaged build on macOS and Windows and the results
  logged; the contract's catalog test passes; the rule-1 scan is clean.

### A6.5 Gate: AB3 with the dock open · todo → HA7
- Lane: bench · Depends: A6.3 · Read: AB3, A4.5, canvas plan section 2.1; ui-plan.md UINV19
- Owns: the `--agent-dock` option of `bench run`, `docs/measurements/A6.5.md`
- Do: extend the A4.5 campaign with the dock open and its log filling, keep the dock-closed cases,
  prepare one command and set `needs-human`.
- Done when: B3, B5 and B9 are recorded from the reference machine by the owner; a miss is recorded
  as a miss.

### A6.6 Names, values and selection in the preview · todo
- Lane: canvas · Depends: A6.1 · Read: 11.6.3, 11.6.4, 11.6.8, AD14, AINV16, INV6, INV11, B10
- Owns: `crates/omnia-canvas/src/overlay/agent.rs`, the selection drawing and `set_agent_ghost` in
  `overlay.rs`, `build_preview_ghost_for` and the request text in
  `crates/omnia-app/src/approval.rs`, `status_bar.rs` and its feed in
  `workspace.rs`, `agent_approval_golden.rs` (cases only)
- Do: carry designator, value and changed text in the ghost types, draw them by 11.6.8, and list old
  → new in the dialog. Compare every parameter, so no changed part is skipped. Hide the selection
  outline while a preview is shown and name the selection in the status bar, by 11.6.8.
- Done when: ATC-diff-01 to ATC-diff-04 pass; the overlay and status bar rules behind ATC-diff-05
  and 06 pass with a preview set directly and no dialog open (A6.3 runs both on the real card);
  a property test finds every changed item marked, and every changed text or parameter also in the
  request or its left-out count (AINV16), in any input order; ghosts allocate nothing once warm (B10); goldens cover each kind in both Themes.

---

## Log

Append one entry per finished or blocked task. Newest last.

```
<date> <task id> <status> — what was done; numbers with hardware; deviations from the plan;
                             anything the next task needs to know.
```

2026-11-17 A0.1 done — wrote mcp-plan.md and mcp-roadmap.md from a review of AGENTS.md,
ROADMAP.md, both canvas and both wiring files, the workspace manifests and the omnia-doc,
omnia-symbols, omnia-canvas and omnia-app sources at f4fd588. Applied mcp-plan.md section 17:
AGENTS.md sources of truth and id prefixes, ROADMAP.md links, the canvas roadmap's `agent`
lane, and canvas plan section 10's use column for serde_json and rustc-hash. Findings for the
owner: the code's `Command` lacks the `follow`, `with_wires`, `DragSegment` and `Paste` forms
the canvas plan sketches (schema v1 follows the code); `Doc` has no fork or snapshot (A1.1);
T2.8 lists all of `omnia-doc` as owned while blocked (AQ14). No id collides with an existing
one. Rule-1 scan: the new and changed files name no other company or product; MCP is named as
an open protocol standard (AQ8). Docs only; nothing measured; no dependency added.

2026-11-20 A0.2 done — HA1 held: the owner delegated it to the agent this date. Every AD
(AD1 to AD14) is DECIDED as written. AQ1 and AQ3 to AQ14 keep their defaults; AQ12 notes the
new `docs/file-format-proposal.md` (still a proposal, so RON test sheets stay); AQ14 is moot
now that T2.8 is `done`. AQ2 was put to the owner, because the published specification now
names 2026-07-28 as current, and that revision is stateless (no `initialize`, version in each
request's `_meta`, `server/discover`, no `ping`, `subscriptions/listen`). Answer: both eras.
AK1 pins 2026-07-28, 2025-11-25 and 2025-06-18. With the owner's approval A0.2 also amended
sections 10 (new 10.5, protocol eras), 11.1 and 11.5 of mcp-plan.md and the A1.8 and A3.2 task
text, so the plan stays true (AGENTS "keep the plans true"). 11.5 records the task timeline:
none in 2025-06-18, experimental Tasks in the 2025-11-25 core, an optional extension in
2026-07-28. Its existing rule therefore maps jobs onto Tasks only in a 2025-11-25 session that
negotiates them; job tools everywhere else. Independent review (a model other than the
author) checked 10.5, AK1 and 11.5 against the published specification. Fixed from it: the
2025-11-25 Tasks claim; progress and cancel share one stdio channel each way; the envelopes,
not the payloads, differ by era; the full caching-hint list; required `clientCapabilities`
metadata and the `-32602` and `data.requested` error details; era selection labelled as Omnia's
policy; "session" in the stateless era as a storage lifetime only; protocol logging deprecated
in 2026-07-28. Next: A1.8 reads the pinned specification pages before coding; 10.5 is a
summary. Rule-1 scan done on the changed files. Docs only; nothing measured; no dependency
added.

2026-11-20 A1.1 done — `Doc::fork` in doc.rs copies all three arenas (reserved slots
included), the point map, the spatial index, the connectivity and the revision, and leaves the
history empty (AD3). `Clone` is derived on `Points`, the index's `Entry`, `Entries` and
`SpatialIndex`, and the connectivity's `PointSlot`, `PointStore`, `Comp`, `Net` and
`Connectivity` (`Arena` was already `Clone`). Tests in doc.rs: a 128-case property test over the
T5.1 generator, which checks at every reached state (undo and redo included) that
`fork == original`, that the derived state is the same (partitions, sheet query order,
junctions), and that the same command on both gives equal `Result<Change, _>`, `PartialEq`
documents and INV10 on each. Two unit tests cover reserved-slot id allocation and the original
staying untouched. Deviations: the T5.1 generator is private to `command.rs`, which A1.1 may not
touch, so the test mirrors it with the same steps, weights, ranges and mapping. The done-when
bench needed `crates/omnia-bench/benches/fork.rs` and its `[[bench]]` entry, outside **Owns**.
Bench, non-reference (Windows development laptop, i7-14650HX, on battery, Silent scheme; certifies
nothing): fork of `10k`, median of run p99s 9.419 ms (range 8.222 to 13.055) over 10 runs, and
17,296,160 incremental live heap bytes in 129,671 allocations per live fork
(docs/measurements/A1.1.md). Independent review (a model other than the author): no defect in
`fork`; added checks after undo and redo steps and a test of the unsorted junction order and
exact `NetId`s through a fork; relabelled the size. The owner delegated the follow-up
decisions: the **Owns** line was widened to the bench and measurement files, and the campaign
scripts stay as run. For
A1.10: AB2's 25 ms includes this fork, and the fork's memory goes against B9. mcp-plan.md
section 3's "no Clone, no fork" finding is now resolved by this task. No dependency added.

2026-11-20 A1.2 done — `SymbolLibrary::place_command(id, at, orient, designator, value) ->
Command` in `crates/omnia-symbols/src/lib.rs` builds `Command::PlacePart`, taking the local pins
(in pin order) and the bounds from the `SymbolDef` (AD11). The signature is as in mcp-plan.md
section 14. Test `a1_2_place_command_world_pins_for_every_symbol_and_orientation`: for every
built-in symbol under all 8 `Orient::ALL`, the applied command is accepted. `Doc::pins` equals
the `SymbolDef` pins mapped by `at + Orient::apply`, in order; the stored `Part` is the one
built; the command carries `def.bounds`. For T5.3: the canvas place tool (`tool/place.rs`)
builds its `PlacePart` with `place_command`, so the tool and the agent share one helper. The two
hand-built `PlacePart`s in `crates/omnia-canvas/src/sheet.rs` (about lines 612 and 752) are test
fixtures and may switch when that file's owner next touches it. Independent review (a model
other than the author) found no bug; it led to a doc note that an unknown `SymbolId` panics, as
`get` does, and to this corrected handoff. No dependency added; nothing measured.

2026-11-20 AQ15 (docs, not a task) — the owner delegated the question that A0.2's review
raised. Answer: job tools in every era, and tasks never advertised. This supersedes the A0.2
entry's per-era mapping of jobs onto 2025-11-25 Tasks. mcp-plan.md section 11.5 now states it
directly, without the conditional rule. Section 10.4 scopes progress and cancellation to the
in-flight request, and A3.2 asserts AQ15 for each pinned revision. Independent review by a
model other than the author. Docs only.

2026-11-21 A1.3 done — new crate `crates/omnia-agent` (deps `omnia-doc`, `serde`, `serde_json`;
dev `proptest`; all already in Cargo.lock and canvas plan section 10, so no licence to log).
`lib.rs` holds `SCHEMA` (AK7) and the AK1 to AK6 constants. `schema/` has the codecs (`part:3`,
`wire:7`, `label:2`, `d1`, `j1`, `pv-` plus 16 hex digits, points `[x, y]`, bounds
`{min, max}`, the AD12 orientation names), the strict request decoder, the operation union and
its params, the section 9.2 edit operations, every result DTO, and the hand-written JSON Schema
module. `error.rs` has 33 codes with typed details; `command_error_kind` maps `CommandError`
with no wildcard arm. `catalog.rs` is the dispatch table: `OpName::ALL` and `EditOpName::ALL`
come from the same macro list as their enums, and `spec` gives each operation its tool name,
tiers, annotations and schema names by exhaustive match. 34 committed schema files under
`crates/omnia-agent/schema/`. Tests: AINV10 (one sample per `CommandError`, `FollowError` and
`Blocker` variant, distinct codes); AINV11 (committed files equal generated, generation is
deterministic and canonical, the catalog equals `OpName::ALL`, the decoder dispatches every
catalog operation, every catalog schema name exists); property tests round-trip every request,
response and error through JSON, validate each against its schema with a small test-only
validator that refuses any keyword it does not implement, and re-parse with object keys
reversed (AINV5's key-order clause); negative tests for unknown fields at each level, malformed
JSON, floats, duplicate keys and the AK2 to AK4 limits. AINV8: the INV12 test's crate list now
includes `omnia-agent`. Deviations, all written into mcp-plan.md: section 9.4 gains
`wire_capture` and `off_lattice` (the wiring tasks added `CommandError::Capture` and
`OffLattice` after the plan), makes `follow_no_route` and `segment_blocked` current, gives the
item codes their ids, and adds `nothing_to_redo`; 9.1 records the decoding rules; 9.3 records
that `modified` carries full item fields and the `validate`, `undo` and `redo` result shapes;
9.5 the file names and the bless command; 10.1 adds `cursor?` and `limit?` to `omnia_query`
(AK4 paging); section 2's `Command` row is updated. Choices the plan leaves open, for A1.4 and
A1.5 to build on or amend in mcp-plan.md: `inspect` `include` is `summary`, `items` or `nets`;
the summary is counts of parts, wires and labels; nets are keyed by `{"kind": "pin" | "wire" |
"label", ..}`; `job_status` and `job_cancel` are in the catalog now because section 14's
`Operation` lists them (until A3 the service can answer `job_not_found`), with no annotation set
since 10.1 gives none. Known looseness: the decoder accepts `null` for an optional field, which
the schemas leave out. For A1.7: the INV12 crate-list line must gain `omnia-cli` when that crate
exists (the line is A1.3's, so A1.7 needs it in its **Owns**), and JSON-lines' `"id"` must be
stripped before `Request::from_slice`, which rejects unknown envelope fields. No GUI dependency;
nothing measured.

2026-11-21 A1.3 done (review fixes) — independent review (a model other than the author)
requested changes; findings 1 to 7 fixed on the same branch, all written into mcp-plan.md
sections 9.1, 9.4, 9.5, 10.1 and 11.2. (1) MCP tool arguments are the params with
`idempotency_key` beside them on apply, undo, redo and save: new committed `<op>.arguments`
schemas are the `inputSchema`, `Request::from_arguments` and `to_arguments` decode and write
them, and both forms give the same request (ATC-edit-03); the envelope is unchanged. (2, 3) The
decoders now validate against the published schema before typed decoding, through a new
`schema/validate.rs`: a validator for exactly the emitted keywords and a small matcher for the
emitted pattern subset, with no codec shortcut. So nulls for optional fields, positional arrays
and `"error": null` are refused. Error paths are JSON Pointers found in byte order of keys,
with the deepest failing alternative, so error bytes do not depend on `preserve_order`. Only
the request size, duplicate keys, integer spelling and bounds corner ordering are
decoder-only. Property tests mutate valid requests (both forms) and responses and check that
the decoder agrees with the published schema text, and that reversed key order gives the same
error bytes. (4) `request_status` `applied {op, revision, response}`: `op` is one of the four
keyed operations, and `response` is a success of that operation, in the schema (per-op
success definitions) and in the decoder; the strategies can only generate such pairs.
(5) Schemas encode the representable ranges: exact decimal patterns up to `u32::MAX` and
`u64::MAX`, a maximum on every `u64`, and K1 bounds corners. (6) `AgentError` no longer stores
`retryable`; the wire flag comes from the code, the schema pins it per code, and the decoder
refuses a contradiction. (7) `OpSpec::available`: `job_status` and `job_cancel` keep their DTOs
but are not listed, not dispatched (`unknown_operation`) and have no committed schema until
A3.1 sets them available; A1.8's `tools/list` builds on the catalog. 44 committed schema files.
For A1.7, in addition to the entry above: when it lifts the JSON-lines `"id"` off a line, it
must keep duplicate-key detection, so it parses the line with `parse_strict` and passes the
rest to `Request::from_envelope_value`, never round-tripping through a plain JSON value first.
Checks rerun locally; no dependency added; nothing measured.
Second review round (a fresh independent review at 78db15f confirmed fixes 1 to 7 and found six
more; all fixed and written into mcp-plan.md sections 9.1 and 9.5). (1) A document's success
(`new`, `open` and the other document operations) now requires `doc_id` and `revision` in its
schema, in `response.json` and in `Response::new`; an audit found no other result missing a
field a client needs. (2) `Request`, `Response` and the new `StoredResponse` have private fields
and checked constructors, and `Bounds` holds only valid rectangles, so the API cannot build a
value its decoder refuses (for example an `applied` status tagged `undo` around a `save`
response). Property tests build values from rule-breaking parts and check that whatever is
accepted decodes back to itself. (3) Both request forms run one order of checks (limits before
the schema; the envelope's `idempotency_key` and unknown fields ordered among the params fields
by name), and a property test compares the two forms' errors on mutated inputs. (4) `-0` is
read as `0`; a lexical scan still refuses fractions and exponents. (5) The validator compares
integers exactly, also beyond 64 bits. (6) Union failures are ranked by pointer segment count,
then first. 44 schema files re-blessed. Checks rerun locally.
Third review round (a third independent review at f2277b1 confirmed round two and found two
blockers and three minor points; all fixed, written into mcp-plan.md sections 9.1, 9.5 and 14).
(1) AK2 now bounds the raw input and both canonical forms: either decoder and `Request::new`
accept a request only if `to_json` and `to_arguments` are both at most 8 MiB, so an accepted or
built request can be sent in either form. MCP arguments whose canonical encoding is exactly 8 MiB
are refused, since the envelope they imply is longer (raw input padded to 8 MiB passes when both
canonical forms fit). Boundary tests sit at exactly the limit and one byte over, for
both forms. (2) Every per-operation envelope schema forbids `result` and `error` together on its
own, apart from the document-handle rule; a differential property test grafts errors, results
and removed handles onto valid responses and checks every per-operation schema against
`Response::from_slice` (and `response.json`). Minor: duplicate-key and number refusals carry no
position, so both forms report them alike, while malformed JSON keeps the raw input's line and
column. A key on an operation that takes none is refused right after the limits in both forms,
so `request_status` with a misplaced outer key gets the MCP form's `/idempotency_key` refusal,
and a key written inside a keyed operation's params is `/params/idempotency_key`. Section 14's
sketch shows the constructors and accessors. Ownership: `crates/omnia-agent/proptest-regressions/`
is outside the subpaths A1.3's **Owns** line lists; it is read as included, since it sits inside
the owned crate and `omnia-doc` commits its regression seeds the same way (the line itself is
unchanged). The branch is updated from `main` (T2.9, #86). Checks rerun locally.

2026-11-22 A1.4 done — new `crates/omnia-agent/src/read.rs` (plus its `mod` line in `lib.rs`
and an `omnia-symbols` dependency in the crate's `Cargo.toml`, which section 14 already lists;
GPUI-free, and the INV12/AINV8 xtask test still passes). Free functions over `&Doc` through its
public API only: `summary`; `item` and `items` (every live item in canonical order, paged);
`query_ids` and `query` over `Doc::query` (`envelope`), `query_within` (WD8 Enclosed) and
`query_touching` (WD8 Intersecting), sorted and deduplicated; `inspect` (exactly what
`include` names); `all_nets` and `nets` (`at`, `wire`, or all); `symbols` and `symbol`. All
results are the A1.3 DTOs; no schema file changed. Nets are grouped by the `NetId`s of
`Doc::net_at` (pins, labels) and `Doc::net_of` (wires), which never leave the module, then
keyed per AD8 and listed in key order. Choices, written into mcp-plan.md (AD8 and a new
"Read results as built at A1.4" note in 9.3): keyset paging with the last item's id as the
cursor; a bad cursor or a `limit` of 0 is `schema_violation` at an envelope-space pointer,
over AK4 `limit_exceeded` first; `inspect`'s `area` pages the `envelope` mode's items while
summary and nets stay whole-document; `nets {at}` with nothing at the point is empty, `nets
{wire}` on a missing wire `unknown_item`; a part whose symbol id the library lacks makes an
items read `internal`; the symbol catalog DTO is `read::SymbolInfo {name, bounds, width,
height, pins}`, with no committed schema until A1.8 publishes the resource. Tests (all in
`read.rs`): nets equal an independent union-find partition of pins, wires and labels over
random lattice sheets, before and after a `Delete` renumbers the nets, with `nets.len() ==
Doc::net_count()`; AINV5: a sheet rebuilt by `Doc::from_items` with each kind in reverse order
gives byte-identical `inspect`, `query` (all three modes), `nets {at}` and `nets {wire}`
responses after the id mapping, and the same request twice or on a `fork` gives the same bytes;
ATC-read-01 on the `100` sheet's geometry saved and re-opened through RON (counts 100, 200, 0;
revision the file's); ATC-net-01 (two interior-crossing wires added in one `AddWires` are two
nets, and the crossing point has none); query modes against the `Doc` calls (property) and a
WD8 case with a pin stub outside the body; paging at every limit from 1 to 21, the AK4 default
of 500, an exactly full last page, a cursor whose item was deleted, and refused cursors and
limits. Every produced result goes through `Response::new`, is validated against the
committed `<op>.response` schema text and decodes back equal. ATC-read-01 rebuilds the `100`
sheet's geometry in the test because `omnia-bench` depends on GPUI; opening it through the
service is A1.5's. For A1.5: map read errors' `/params/...` pointers for the MCP form as the
decoder does, and resolve `doc_id` before calling these functions. Checks: fmt, workspace
clippy, omnia-bench clippy with `scene-counts,readback`, tests of omnia-agent, xtask,
omnia-doc and omnia-symbols ran locally and pass; `cargo deny` passes bans, licences and
sources and fails only advisories, on the known `RUSTSEC-2026-0592` (`url 2.5.8`), which is
being fixed separately. The full `cargo test --workspace` is left to CI. Nothing measured.

2026-11-22 A1.5 done — new `crates/omnia-agent/src/{host.rs, ops.rs, preview.rs, diff.rs,
service.rs}`, their `mod` and `pub use` lines in `lib.rs`, and `rustc-hash = "2"` in the crate's
`Cargo.toml` (section 14 lists it; already in Cargo.lock and canvas plan section 10, MIT OR
Apache-2.0; GPUI-free and runtime-free, the INV12/AINV8 xtask test passes). `host.rs`: the
`DocHost` trait (`insert`, `remove`, `doc`, `apply`, `undo`, `redo`, `gesture_active`; an
unknown handle is `document_not_found`) and `HeadlessHost`, which forwards each edit to the
`Doc` method of the same name. `ops.rs`: operations to one `Command` (one operation is its own
command, several a `Batch`), `place_part` through `SymbolLibrary::place_command` (AD11). The
follow policy and `with_wires` come from the session's WK10 `WiringPrefs` until A2.2 and A2.3
add the fields. `preview.rs`: `run` (fork plus `Doc::apply`) and `preview_id`, an FxHash of a
domain tag, `doc_id`, base revision, the operations' canonical JSON and those preferences.
`diff.rs`: the dirty-bounded diff, one page of at most 500 entries (added, then removed, then
modified). `service.rs`: `AgentService` with sessions, dispatch of every available operation,
`expected_revision` on validate, preview, apply, undo and redo, `preview_mismatch`, the AK5
idempotency cache (oldest evicted first), `request_status`, revision-checked undo and redo, AK6
on `new`, and `in_form`/`handle_in`, which rewrite envelope-space error pointers for the MCP
arguments form (A1.4's handoff). `apply` previews on a fork first, so every refusal and the
diff come before the live document moves, then commits the same command. Choices, written into
mcp-plan.md (11.2 and 11.3 "as built" notes, a new 11.4a, section 14's sketch): a success or a
non-retryable failure is stored under its key, a retryable one is not (it applied nothing and
invites a retry), so `request_status` reports `failed` only for non-retryable errors; a
preview id is not stored, since a matching hash is by construction the id a preview of the same
request returns (11.3), so apply needs no record of previews; responses about an open document
carry `doc_id` and its revision after the request, errors included, and `document_not_found`,
`idempotency_conflict`, `capabilities` and `request_status` carry neither; an unknown session
is `internal`. Interim until A1.6: `open`, `save`, and `close` of a dirty document are
`unsupported_in_mode` (discarding is tier 3); `close` of a clean document works. Deviations
from section 14's sketch, recorded there: `handle(session, &Request)` has no `CallContext` and
there is no `poll_job` (A3.1 adds both); `new(host)` takes no policy (A1.6 adds one);
`DocHost` gains `insert` and `remove`, wraps the document results in an outer
`Result<_, AgentError>` for unknown handles, and has no `request_approval` yet (A4). Tests
(31 new; omnia-agent lib now 100): property tests with 64 cases each over random sheets built
through the service and random batches of all seven operations (missing ids, unknown symbols,
off-lattice moves, zero-length wires, wrong text fields mixed in): AINV2 (preview change and
diff equal apply's, `validate`'s change equal, the after-state `==` an independent fork, the diff
equal a brute-force comparison of every item, refusals identical); AINV3 (on twin services,
reads, validate and preview, stale ones included, leave the document `==` with the same history
cursor, and the next five undo and redo responses are byte-identical); AINV4 and AINV6 (random
apply, undo and redo at revision offsets with right, wrong or no preview ids); AINV7 (a key
pool with exact replays: identical bytes, no change; conflicts; `request_status` against a
model). AINV1 is a source scan: it finds every `&mut self` method of `impl Doc` in
`omnia-doc/src`, checks that the public ones are exactly `apply`, `undo` and `redo` and that no
public function takes `&mut Doc`, then checks that no file under `omnia-agent/src` calls any of
the others. ATC-edit-01 to ATC-edit-06 are unit tests, ATC-edit-06 with the person's edit made
through `host_mut`. Every response a test produces is validated against the committed
`schema/<op>.response.json` read from disk and decodes back equal. Also unit tests for
request_status, conflicts, cache eviction at 257 keys, AK6, close, sessions, nothing to undo or
redo, error codes per refusal, capabilities, both error-pointer forms, and AINV5 (reversed key
order gives the same bytes). The service tests are inline in `service.rs` (about 1,600 lines),
because a `service/tests.rs` file would be outside **Owns**. For A1.6: wiring `open`, `save`
and dirty `close` changes `service.rs` (dispatch, a path on the session's document entry,
`saved_revision` on save), so A1.6's **Owns** needs `service.rs` beside `files.rs` and
`approval.rs`; `AgentService::adopt` (crate-private) registers an opened document under AK6;
`approval_required` is retryable and therefore never cached. For A1.7 and A1.8: one
`open_session` per process or stream, then `handle_in` with the request's `Form`. For A1.10: a
`preview` is one fork, one apply and the diff; an `apply` is that plus the commit. Checks run
locally and passing: `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D
warnings`; `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D
warnings`; `cargo test` of omnia-agent, omnia-doc, omnia-symbols and xtask; `cargo deny check`
(advisories, bans, licences and sources ok). The full `cargo test --workspace` is left to CI.
Rule-1 scan of the changed files done. Nothing measured.

2026-11-23 A1.6 done — new `crates/omnia-agent/src/{files.rs, approval.rs}`, wired into
`service.rs` and re-exported from `lib.rs` (no new dependencies; INV12/AINV8 xtask test passes).
`files.rs`: `Roots` canonicalises configured root directories in configured order (`Roots::empty`
refuses every path); lexical screening runs before any filesystem or network call and rejects
empty paths, NUL bytes, `..` in both POSIX `/` and Windows `\` forms, colons in non-prefix
segments (blocking ADS/drive-relative paths), and foreign absolute, UNC, device (`\\.\`), or
verbatim (`\\?\`) prefixes unless matching a configured root; top-down ancestor checks
canonicalise every existing directory inside roots so symlinks, Windows NTFS junctions, and
dangling links that escape roots all return `path_outside_root` without probing outside targets
or leaking filesystem existence. `open_doc` enforces `MAX_FILE_BYTES` (AK2) before and during
reading, maps unsupported RON versions to `unsupported_file_version`, and maps corrupt files to
`io_error` without echoing file text (AD14). `save_doc` / `write_staged_with` serialises in
memory, enforces `MAX_FILE_BYTES` (AK2), writes a unique sibling `.omnia-save-<pid>-<seq>.tmp`
file, syncs, and renames over the target, cleaning up the temp file on failure so existing files
remain untouched. `approval.rs`: `Tier`, `TierDecision`, `Policy` (`Policy::headless` implements
AQ4; `Policy::custom` supports explicit decisions including `Deny`), `GuardedEffect` with 64-bit
FxHash digests (`ed-<16 hex>`, AQ10) bound to effect kind, `doc_id`, `revision`, and canonical
path / `preview_id`, and per-session `ApprovalStore` (one-shot `ap-<n>` challenges, reusing the
active id for repeated unapproved calls so AINV5 holds, and consuming a grant only after the
guarded operation succeeds). `service.rs`: `AgentService::new(host, policy)` /
`headless_with_roots(roots)`, `open`, `save`, and dirty `close` (always requiring
`discard_unsaved: true` regardless of policy, plus matching tier-3 approval), with `DocEntry`
tracking canonical path and `saved_revision`. Updated `mcp-plan.md` sections 11.4a, 12.1 and 14
(Rule 19). Tests (`omnia-agent` lib now 113 passing): 128-case AINV12 proptest over POSIX and
Windows traversal/absolute/UNC/drive-relative/ADS/NUL and symlink/NTFS-junction escape paths;
lexical UNC/device no-probe timing test; AINV9 tests for file overwrite and dirty close
(including `Allow` without `discard_unsaved`, `Deny` on save, revision invalidation, and
one-shot consumption); ATC-save-01 (tier-2 new file, tier-3 overwrite challenge + echo +
idempotent replay, clean close, reopen + inspect); ATC-path-01 at both `Roots` and service
levels; half-way staged-write failure keeping original bytes and cleaning temp files; AK2 size
and version checks; multi-root configured-order resolution. Checks run locally and passing on
Windows: `cargo fmt --all --check`; workspace clippy `-D warnings`; `omnia-bench` clippy with
`scene-counts,readback` `-D warnings`; `cargo test -p omnia-agent -p omnia-doc -p omnia-symbols
-p xtask`; `cargo deny check`. Full `cargo test --workspace` left to CI. Rule-1 scan done.
Nothing measured.

2026-11-23 A1.7 done — new crate `crates/omnia-cli`, binary `omnia` (deps `omnia-agent` and
`serde_json`, both in canvas plan section 10 and Cargo.lock, so no licence to log; the
workspace's `crates/*` glob already makes it a member). `main.rs` parses arguments by hand and
dispatches; `call.rs` answers one envelope (argument text, or `-` for standard input) on a
session that ends with the call; `jsonl.rs` is `omnia serve`, one session per stream, one
response line per request line, flushed after each. `omnia capabilities` prints the `result`
of a `capabilities` request byte for byte; `omnia schema` lists the published names and
`omnia schema NAME` prints a committed schema's bytes. Exit codes: 0 success, 1 a tool error
(a request that does not decode included) or an I/O failure on the standard streams, 2 a usage
error (unknown command or option, missing or extra request, a `--root` that is not a
directory, an unknown schema name); `serve` exits 0 at the end of its input. Standard output
carries only results; usage errors and diagnostics go to standard error. As the A1.3 log asked,
the JSON-lines `id` is lifted after `parse_strict` and the rest goes to
`Request::from_envelope_value`, so duplicate keys (a second `id` included) are still refused;
AK2 is checked on the raw line first. Choices, written into mcp-plan.md (a new "as built at
A1.7" note after the 9.1 decoding rules, and one under section 14's command-line table): the
`id` is a string or a 64-bit integer, anything else `schema_violation` at `/id`; the response
line puts `"id"` first and is otherwise the bytes `call` prints; a line over AK2, unparseable or
with a refused `id` is answered without one; empty and whitespace-only lines are skipped;
`\r\n` reads like `\n`; reading keeps at most one byte past AK2 and reports the full length.
AINV8: the INV12 xtask crate list now includes `omnia-cli` (the change A1.3 deferred here).
Tests (9, inline in `main.rs`, run on in-process byte streams through the same `run` that
`main` calls, since `tests/transcripts/` is A1.8's): AD1, a corpus of 26 single requests
(successes, every step of 9.1's order of checks, AK2 at exactly the limit and one byte over,
AK4, ATC-path-01's `..`, a missing and a non-ASCII path, AINV5 reversed keys) gives the same
bytes through `call REQUEST`, `call -`, and `serve` with `\n`, `\r\n` or no final line end,
each validated against its operation's published response schema, with call's exit code
following the outcome; the same lines with string, positive and negative integer ids differ
only by the echo (or, when nothing can be echoed, equal `call` on the same bytes); a session
transcript (ATC-edit-01 loop with the preview id, AINV7 replay, `request_status`, ATC-edit-02,
nets, undo, redo, a tier 2 save, a tier 3 overwrite challenged and echoed, a malformed line
mid-session, close, reopen, inspect) with mixed line ends and blank lines equals, line for
line, what the service answers in-process plus the echoed ids; an oversized line is refused
with its full length and the session goes on; bad ids; `capabilities` equals the call's
result; `schema` equals every committed file (CRLF-normalised, as AINV11 reads them); 16
usage errors exit 2 with empty stdout; a closed stdout exits 1 with the reason on stderr. The
real binary was also run by hand on Windows (call, serve, capabilities, schema). Checks run
locally on Windows and passing: `cargo fmt --all --check`; `cargo clippy --workspace
--all-targets -- -D warnings`; `cargo clippy -p omnia-bench --all-targets --features
scene-counts,readback -- -D warnings`; `cargo test --workspace`; `cargo deny check` (advisories,
bans, licences, sources ok; a first attempt failed to load the advisory database with a
Windows paging-file error during a parallel build, and passed when rerun alone). Rule-1 scan
of the changed files done. Nothing measured.

2026-11-23 A1.7 done (review fixes) — independent review (a model other than the author) of
8649cb7 requested changes; all fixed on the same branch. (1) Blocking: `serve` dropped a `\r`
at the end of the input even with no `\n` after it, so an unterminated line ending in `\r`
differed from `call -` on the same bytes (an AK2-plus-one line was accepted, and a malformed
`{\r` reported another column). `jsonl.rs` now drops the `\r` only of a consumed `\r\n`; new
test `a1_7_ad1_a_carriage_return_at_the_end_of_input_is_part_of_the_line` covers `{\r`
(column counted), a line of exactly AK2 bytes ending in `\r` (accepted) and one byte over
(refused with the full length) through `call -`, `call REQUEST` and `serve`, plus the same
lines with a `\n` after them; it fails on the old code. mcp-plan.md 9.1's A1.7 note says so.
(2) Blocking: A1.7's **Owns** line now lists the INV12 crate-list line in `xtask/src/main.rs`,
as A1.3's handoff required. (3) The `call` usage text shows `[--] REQUEST` and says to put `--`
before a request that starts with `-`; a test checks that `call -1` is a usage error and
`call -- -1` is answered like `serve` answers `-1`; section 14's A1.7 note mentions `--`.
Checks rerun locally on Windows, all passing: fmt, workspace clippy, omnia-bench clippy with
`scene-counts,readback`, `cargo test --workspace`, `cargo deny check`. Nothing measured.

2026-11-25 A1.8 done — new `crates/omnia-cli/src/mcp.rs` (wired into `crates/omnia-cli/src/main.rs`
as `omnia mcp [--root DIR]...`) and 6 exact transcript fixture pairs under
`crates/omnia-cli/tests/transcripts/` (`atc-mcp-01`, `atc-mcp-02`, `stateless-era`,
`prompt-inspect-sheet`, `prompt-place-and-wire`, `prompt-safe-edit-loop`). Hand-written JSON-RPC
2.0 over newline-delimited stdio with no new dependencies and no async runtime (AQ1, AINV8). Both
AK1 protocol eras are served by one binary with one-era-per-process selection on the first valid
request (section 10.5): `initialize` locks the handshake era (`2025-11-25`, `2025-06-18`; unknown
or missing version answers `2025-11-25`), with `notifications/initialized`, `ping`,
`resources/subscribe`/`unsubscribe`, and `logging/setLevel`; any non-`initialize` request carrying
`_meta["io.modelcontextprotocol/protocolVersion"]` locks the stateless era (`2026-07-28`), with
required per-request `_meta` (`protocolVersion` and `clientCapabilities`; missing is `-32602`),
`server/discover`, `UnsupportedProtocolVersionError` (`-32022`, `data: {supported, requested}`),
`resultType: "complete"`, caching hints (`ttlMs`, `cacheScope`) on discovery, list and read
results, `subscriptions/listen` with `notifications/subscriptions/acknowledged` and
`notifications/cancelled` teardown, and optional per-request `io.modelcontextprotocol/logLevel`.
Cross-era messages and pre-selection non-`initialize` requests without `_meta` are refused
(`-32600`, no era guessing). Tasks are never advertised in any revision (AQ15). `tools/list` is
built from `Catalog::current()` with compact canonical `inputSchema`/`outputSchema` and
`ToolAnnotations` (AINV11); `tools/call` extracts the raw JSON slice of `params.arguments` so
`Request::from_arguments` enforces strict duplicate-key, integer-spelling and AK2–AK4 rules
identically to `omnia call`/`serve` (AD1), dispatching via `AgentService::handle_in(...,
Form::Arguments)` and returning `structuredContent` + a text block with identical JSON (`isError:
true` on domain/argument errors; `-32602` on unknown tool names). All section 10.2 A1 resources
(`omnia://capabilities`, `omnia://schema/{name}`, `omnia://docs`, `omnia://doc/{doc_id}`,
`omnia://doc/{doc_id}/items{?cursor}`, `omnia://doc/{doc_id}/nets`, `omnia://symbols`,
`omnia://symbols/{name}`) and all three static section 10.3 prompts (`omnia_inspect_sheet`,
`omnia_place_and_wire`, `omnia_safe_edit_loop`) are implemented without ever splicing document text
into descriptions, prompts, errors or logs (AD14). JSON serialization uses explicit field ordering
so transcripts are byte-identical regardless of `serde_json` features (AD8, AINV5). Note for A1.9
and future tasks: `omnia://schema/{name}` serves the committed `omnia-agent` schemas plus the
`symbols` and `symbol` JSON Schema 2020-12 documents published beside `omnia://symbols` in `mcp.rs`
(section 9.3). Tests (20 in `omnia-cli`: 10 in `main.rs`, 10 in `mcp.rs`): exact byte-for-byte transcript
verification for all 6 fixtures (ATC-mcp-01, ATC-mcp-02, stateless era, and all 3 prompts),
handshake version negotiation and AQ15 assertions, stateless discovery and `-32022`/`-32602`,
one-era-per-process and no-guessing, AINV11 `tools/list` vs catalog/schemas, AD1 strict
`tools/call` arguments, all resource URIs and handshake subscriptions, logging level filtering and
AD14 hostile-text check, AK2 oversized line recovery, and `--root` save/close tracking. Verified
the compiled `omnia mcp` binary directly on stdin/stdout transcripts on Windows. Checks run locally
on Windows and passing: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D
warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D
warnings`, `cargo test --workspace`, `cargo deny check`. Rule-1 scan done on changed files.
Nothing measured.

2026-11-25 A1.8 review fixes — addressed all PR #129 independent review findings: validate
opening stateless requests (`_meta` structure, non-handshake method, known stateless method)
before locking `Era::Stateless` while preserving the `-32022` probe exception (AK1, section 10.5);
return `-32602` instead of retired `-32002` for missing resources in the 2026-07-28 stateless era;
check `Operation::RequestStatus` before keyed `Save` dispatch so idempotent replays cannot roll
back `omnia://docs` path tracking (AINV7, section 11.2); add an iterative RFC 8259 fallback
envelope parser preserving raw `params.arguments` so valid JSON like `1e400` reaches
`Request::from_arguments` and returns a structured `isError: true` response with the request id
(AD1, section 10.1); require the `notifications` filter object on `subscriptions/listen`; enforce
`notifications/initialized` readiness in the handshake era (allowing only `ping` beforehand);
update `omnia_inspect_sheet` prompt (and re-bless `prompt-inspect-sheet.out.jsonl`) to use item
geometry for free wire ends and report all single-pin nets; defer `Era::Stateless` commitment
until opening method and `CallToolRequestParams` wire-shape validation succeeds (keeping the
`-32022` era-lock exception strictly for `server/discover`), require `capabilities` and
`clientInfo` on `initialize` before committing `Era::Handshake`, return `-32602` on opening
`server/discover` without `_meta` while staying undecided, make `skip_json_value` fully iterative
(safe on 10,000-deep lines) and bound `has_duplicate_keys` recursion depth, and publish
`omnia://schema/symbols` and `omnia://schema/symbol` (section 9.3); corrected test count note (25
total in `omnia-cli`: 10 in `main.rs`, 15 in `mcp.rs`). Nothing measured; rule-1 scan clean.

2026-11-25 A1.9 done — wrote `docs/agent/omnia-agent.md`, `docs/agent/evidence.md`, and
`docs/agent/CHANGES.md` (mcp-plan.md section 13, AK7, AINV11), plus automated drift-detection
integration tests in `crates/omnia-cli/tests/contract.rs` (4 tests, needed by A1.9's done-when
check; touches no existing source file). `omnia-agent.md` documents the `omnia.agent/1`
contract with counts, units and limits taken directly from `omnia capabilities`
(`Catalog::current()`): 3 pinned MCP revisions (`AK1`), 14 active operations/tools, 7 edit
operations, 33 error codes (4 retryable), 8 orientations, 3 text fields, 44 committed JSON
Schema files plus 2 MCP-published symbol schemas, 3 static prompts, 6 exact CI transcript
fixture pairs, evidence tiers, known limitations, forbidden agent behaviours, and the section 13
safe edit loop. Every example points to an exact transcript fixture under
`crates/omnia-cli/tests/transcripts/`. `evidence.md` maps `AINV1`–`AINV13`, `ATC-read-01`,
`ATC-net-01`, `ATC-edit-01`–`06`, `ATC-save-01`, `ATC-path-01`, `ATC-mcp-01`–`02`, prerequisites
and gates to their verified files and test functions. `contract.rs` checks byte-for-byte parity
between `omnia capabilities` and `Catalog::current()`, bidirectional set and field parity for
operations/tools, edit operations, error codes, counts, units and limits (with negative mutation
tests proving missing or extra tools, operations, edit operations, error codes, retryable flags
or counts fail), completeness of transcript fixture references, and existence of every file and
test cited in `evidence.md`. Checks run locally on Windows and passing: `cargo fmt --all
--check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p omnia-bench
--all-targets --features scene-counts,readback -- -D warnings`, `cargo test --workspace`, and
`cargo deny check`. Rule-1 scan clean across all new and changed files (no other companies or
commercial products named; MCP named as an open standard per AQ8). No dependency added; nothing
measured. Next: A1.10 (Milestone A1 gate and HA2).

2026-11-25 A1.9 review fixes — addressed all PR #134 independent review findings (Opus 5.5):
downgraded the 5 reserved/unreturned error codes (`unsupported_in_mode`,
`protocol_version_unsupported`, `user_gesture_in_progress`, `cancelled`, `job_not_found`) to
`implemented (read in code)` in `docs/agent/omnia-agent.md`; widened A1.9's **Owns** line to
include `crates/omnia-cli/tests/contract.rs`; tightened the contract's opening CI-check claim,
added predicted pins to safe-loop step 3, and removed engine names from limitation 2 for strict
Rule 1; kept `AINV11` scoped to catalog/schemas in `evidence.md` (citing section 13 for the
contract test) and added `files.rs`'s `staged_write_failure_halfway_keeps_old_file_and_cleans_temp`
to `ATC-save-01`; hardened `contract.rs` to verify MCP prompt/symbol-schema counts, parse
orientations and text fields as strict sets, check planned tokens against active ops/edit ops,
reject duplicate count/unit keys and orphan/commented test citations, check non-planned gate
records, and expand negative mutation coverage. Merged `origin/main` (PR #131). Nothing measured;
Rule-1 scan clean.

2026-11-28 A1.10 needs-human — prepared Milestone A1 gate (`AB1`, `AB2`, `AINV1`–`AINV12`, `HA2`).
Added `crates/omnia-bench/benches/agent.rs` (`[[bench]]` entry and `omnia-agent` dev-dependency in
`crates/omnia-bench/Cargo.toml`) exercising `inspect` summary (`inspect_summary_10k`, `AB1` < 5 ms
p99) and `preview` of a 100-part `Move` (`PartId(0)..PartId(100)`, delta `(GRID_NM, GRID_NM)`,
`preview_move_100_10k`, `AB2` < 25 ms p99, peak extra heap vs `B9`) on the seeded `10k` stress
sheet loaded via `AgentService`'s public `open` API, timing full `Request::from_slice ->
AgentService::handle -> Response::to_json` with a bench-local resettable peak-tracking allocator.
Added frozen 10-pass rotating campaign scripts (`docs/measurements/A1.10/run.sh` for Orion under
canvas plan §2.1, `run.ps1` for Windows, and `summarize.py`). Non-reference Windows diagnostic
campaign (`i7-14650HX`, Windows 11, `Silent` scheme, mixed battery passes 01–05 / AC passes 07–10,
shared session; certifies nothing, `docs/measurements/A1.10.md`): `inspect_summary_10k` median p99
`0.133 ms` (range `0.046`–`0.188 ms`, median p50 `0.042 ms`, peak extra heap `15,730 B` / `0.02 MiB`,
`159` allocs); `preview_move_100_10k` median p99 `47.559 ms` (range `17.683`–`100.690 ms`, quiet
passes `17.7`–`21.1 ms`, median p50 `32.276 ms`, peak extra heap `24,497,286 B` / `23.36 MiB` /
`24.50 MB` vs `B9` `300 MB`, `97,107` allocs; `AB2` flagged as a risk on Orion `i5-7300U`). 10×
Milestone A1 `AINV` verification (isolated GPUI-free target on Windows, all passed): `omnia-doc`
`a1_1_fork_equals_original_and_commits_identically` at `PROPTEST_CASES=1280` (1/1, `93.86 s`);
`xtask` `AINV8`/`INV12` (1/1); `omnia-cli` (29/29: 25 unit + 4 contract); `omnia-agent` `--lib`
across 10 distinct `PROPTEST_RNG_SEED`s `1001`–`1010` (113/113 × 10 = 1,130/1,130 in `205.08 s`,
giving `640` cases for `AINV2`/`3`/`4`/`6`/`7`, `1,280` for `AINV12`, `2,560` for `AINV5` read,
`5,120` for `AINV5`/`11` schema). Logged for the `agent` lane: `crates/omnia-agent` uses
`ProptestConfig::with_cases(N)` which ignores `PROPTEST_CASES`; adopting `omnia-doc`'s
`proptest_config(default_cases)` helper will allow single-run `PROPTEST_CASES` scaling at `A2.5`.
Standard checks passed locally on Windows (fmt, workspace clippy, `omnia-bench` clippy with
`scene-counts,readback`, `cargo test --workspace`, `cargo deny check`). Rule-1 scan clean. Status
left `needs-human` awaiting Orion reference run (`bash docs/measurements/A1.10/run.sh
--with-invariants`) and owner `HA2` MCP client transcript.

2026-11-28 A1.10 review fixes — addressed all 5 blocking findings and 2 non-blocking notes from
PR #165 independent review: (1) split `benches/agent.rs` into an uninstrumented default latency
binary (standard allocator, zero counting-allocator overhead during timed `AB1`/`AB2` samples) and
an opt-in `--features agent-mem-probe` binary (`crates/omnia-bench/Cargo.toml`) run separately
after timing against the identical frozen workload, renaming `response_live_heap_bytes` to
`call_artifacts_live_heap_bytes` (`Request` + `Response` + JSON); (2) removed the unverified
`AGENT_BIN` override from `docs/measurements/A1.10/run.sh` so both binaries always build directly
from the recorded checkout and are hashed before and after; (3) replaced every `assert` in
`docs/measurements/A1.10/summarize.py` with explicit runtime validation (`SystemExit`) covering
passes, row counts, `planned-order.txt` / `order.txt` exact match, before/after snapshots, and
memory-probe wire parity (verified under `python -O`, including negative tamper check); (4) fixed
`docs/measurements/A1.10.md` to report allocator-tracked heap in exact bytes and binary MiB
(`1 MiB = 1,048,576 B`, matching `omnia-bench` `memory_mb`) without summing Windows heap with
Orion process-private `B9` baselines; (5) updated A1.10's **Owns** line to list
`crates/omnia-bench/Cargo.toml` and `docs/measurements/A1.10/`; (6) fixed `run.ps1` to resolve
relative `-OutputDirectory` before `Push-Location`, drop the hard-coded `CARGO_TARGET_DIR`, and
restore modified env vars on exit. Re-ran clean 10-pass uninstrumented Windows diagnostic campaign
(`i7-14650HX`, Windows 11, battery, `Silent` scheme; certifies nothing): `inspect_summary_10k`
median p99 `0.108 ms` (range `0.036`–`0.310 ms`, p50 `0.037 ms`), `preview_move_100_10k` median
p99 `26.292 ms` (range `14.336`–`46.987 ms`, p50 `16.847 ms`, quiet passes `14.3`–`19.2 ms`);
separate `agent-mem-probe`: `inspect_summary_10k` peak extra `15,730 B` (`0.02 MiB`),
`preview_move_100_10k` peak extra `24,497,286 B` (`23.36 MiB`). Status remains `needs-human`.

2026-11-29 A1.10 needs-human — executed the frozen Orion campaign (`bash
docs/measurements/A1.10/run.sh --with-invariants`) on `orion-laptop` (`i5-7300U`, 2 cores /
4 threads, `HD Graphics 620` [unused, CPU-only], `Arch Linux` `7.2.7-arch1-1`, KDE Plasma
Wayland `1920x1080` 100% 60.01 Hz, AC `Mains` online and `performance` governor on all 4 CPUs
in all 40/40 before/after snapshots) at `origin/main` (`fb4be1d`); artifacts retained in
`docs/measurements/A1.10/orion-2026-11-29/` and recorded in `docs/measurements/A1.10.md`.
**Diagnostic evidence only (certifies neither `AB1` nor `AB2`):** an open browser process
appeared in all 40 condition snapshots, violating canvas plan §2.1's requirement that other user
applications be closed (Baloo `baloo_file_extractor` is a background desktop service recorded
per §2.1; `1m` loadavg `1.87`–`2.58`). Uninstrumented 10-pass rotating latency numbers (no
retries, no discarded runs; `summarize.py` reproduces `summary.txt` byte-for-byte): `AB1`
(`inspect_summary_10k`, `< 5 ms` p99 threshold) measured median p99 `0.256 ms` (range
`0.064`–`0.538 ms`, median p50 `0.053 ms`, max `0.862 ms`, Criterion median `0.060 ms`; below
threshold, not certified); `AB2` (`preview_move_100_10k`, `< 25 ms` p99 threshold) measured
median p99 `25.938 ms` (range `24.724`–`29.430 ms`, median p50 `19.620 ms`, max `30.569 ms`,
Criterion median `18.056 ms`, `+0.938 ms` over threshold; passes 04–05 dipped to `24.851` /
`24.724 ms`; not certified). Separate Orion `agent-mem-probe`: `inspect_summary_10k` open
`27,109,463 B` (`25.85 MiB`), peak extra `15,730 B` (`0.02 MiB`), `159` allocs;
`preview_move_100_10k` open `27,111,387 B` (`25.86 MiB`), peak extra `24,497,286 B` (`23.36 MiB`,
recorded against `B9`), `97,107` allocs. The original `run.sh --with-invariants` invocation was
interrupted during initial `omnia-doc` compilation inside the post-timing invariant step and is
recorded as `incomplete` in `status.txt`; the 10-pass timed data, memory probes, and
`summarize.py` output were preserved intact without retry, and the exact post-timing 10×
Milestone A1 `AINV` suite was executed separately against identical `HEAD` `fb4be1d` and
**passed**: `omnia-doc` `Doc::fork` (`PROPTEST_CASES=1280`, 1/1 in `102.12 s`), `xtask`
`AINV8`/`INV12` (1/1 in `2.37 s`), `omnia-cli` (29/29: 25 unit + 4 contract), `omnia-agent`
`--lib` across 10 `PROPTEST_RNG_SEED`s `1001`–`1010` (115/115 × 10 = `1,150/1,150`, 0 failed,
`294.49 s` test time). Lightweight checks run locally on Orion (zero Rust source changes):
`cargo fmt --all --check` pass, `git diff --check` pass, `summarize.py` reproducibility pass,
Rule-1 scan clean; `cargo deny check` (not installed on Orion), workspace `clippy` (noting the
pre-existing Linux unused-variable warning at `crates/omnia-bench/src/spike/shell_cache.rs:1657`,
untouched as outside A1.10's **Owns** list), and full `cargo test --workspace` (skipped after
reclaiming `target/debug` disk space on Orion) left to CI. Status remains `needs-human → HA2`
awaiting a §2.1-compliant Orion run with other user apps closed (plus owner decision on `AB2`)
and the owner's `HA2` MCP loop transcript.

2026-11-30 A1.10 needs-human — ran one fresh frozen Orion section 2.1 campaign at clean main `67cce77` (owner-approved, started remotely over SSH after owner-confirmed user apps were closed), with AC, four `performance` governors, `power profile: unavailable`, and complete process lists recorded in all 40 timed snapshots, and unchanged binary/HEAD hashes. Retained `docs/measurements/A1.10/attempt-6tMNIHvH/` (original order, individual CSVs, raw archive, snapshots, summary, condition audit and full 10x invariant log). AB1 median run p99 `0.082549 ms` (`0.061860`–`0.106025 ms`), AB2 `18.174172 ms` (`17.039630`–`22.052644 ms`), both below their thresholds; AB2 peak extra heap `25,556,170 B` (`24.37 MiB`), recorded against B9 without claiming the GUI memory gate. The 2026-11-29 (`fb4be1d`) and 2026-11-30 (`67cce77`) runs are not like-for-like (C1.1 / PR #175 changed `omnia-doc` between them); original diagnostic evidence is unchanged. Caveat: these AB1/AB2 numbers apply to `67cce77`; PR #182 (`4543e4c`) subsequently rewrote `Doc::fork` and `crates/omnia-agent/src/diff.rs` on `main`, so AB2 needs a post-#182 Orion run, or an explicit owner waiver, before A1.10 advances to `done`. Fork 1,280 cases, independence check, 29 CLI tests and 115 agent tests x 10 seeds all passed. No retry or discarded runs; restored all four governors to `powersave`. Formatting, summary replay, provenance/conditions audit and diff checks pass locally; cargo-deny is unavailable on Orion, so standard clippy, workspace tests and deny are left to CI (deny verified locally on Windows). No Rust, threshold or dependency change. HA2 walkthrough/owner acceptance still pending; do not advance A1.10 to done or P3.1 past its dependencies.

2026-11-30 A1.10 done (HA2 accepted) — owner completed the `mcp-plan.md` section 13 safe edit loop against `omnia mcp --root <throwaway-dir>` (built from `44aa0d0`, including PR #182) from an external MCP client over stdio (`omnia_capabilities`, `omnia://symbols` discovery after `unknown_symbol`, `omnia_new`, `omnia_inspect`, `omnia_preview` `pv-7590b4ea6942305f`, `omnia_apply` with `expected_revision: 0` and `idempotency_key`, `omnia_nets`, `omnia_save` RON v3, `omnia_open` and `omnia_inspect` round-trip match). Transcript recorded in `docs/measurements/A1.10/ha2-transcript.md`. Owner accepted `HA2` and explicitly waived a post-PR-#182 Orion re-run of `AB2` (noting PR #182 was a CoW performance optimisation after `67cce77` already passed at `18.174 ms` < `25 ms`). Rule-1 scan of new/changed text clean; docs only, no code or dependency change. A1.10 is `done`, unblocking Milestone A2, A3 and the A1.10 prerequisite of P3.1.

2026-11-30 A2.1 done — added read-only planner query operations `route` (`omnia_route`), `snap` (`omnia_snap`) and `hit` (`omnia_hit`) in `crates/omnia-agent/src/plan_tools.rs` backing `omnia_doc::route::route`, `omnia_doc::snap` and `omnia_doc::hit_test` (`WD4`, `WD5`, `WINV10`, `AD8`, `AD12`, `AINV3`, `AINV5`, `AINV8`, `AINV11`). Deviation from A2.1's Owns line (`plan_tools.rs` only): wiring new catalog operations required also touching `crates/omnia-agent/src/{catalog.rs,service.rs,lib.rs}`, `crates/omnia-agent/src/schema/{request,response,json,mod,tests}.rs`, committed schemas under `crates/omnia-agent/schema/` (9 new files, 53 total), `crates/omnia-cli/tests/transcripts/atc-mcp-01.out.jsonl` (`tools/list`), `docs/agent/{omnia-agent.md,evidence.md,CHANGES.md}` (contract drift check), and `mcp-plan.md` (§9.3, §10.1). Unit and property tests (`plan_tools::tests::a2_1_*`) prove direct-call parity on randomized sheets, geometric + validator `WINV10` compliance for every returned route, all five `WD5` snap classes, hit/miss omittance, non-`Sheet` Pin blocker through `AgentService`, `i32` extreme out-of-sheet `Blocked { Sheet }` safety, `AINV3` immutability, and strict schema/defensive precondition refusals. Addressed independent review notes (N1–N4, N6). Local checks on Windows: `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli -p xtask --all-targets -- -D warnings`, `cargo test -p omnia-agent -p omnia-cli -p xtask`, `cargo deny check`, `git diff --check`, Rule-1 scan clean; full workspace clippy/tests and bench clippy (`scene-counts,readback`) left to CI. No budget measured; no dependency added.

2026-11-30 A2.2 done — added optional `invert_follow: bool` (omitted / default `false`) on `move` and `reorient` edit operations (`EditOp::Move`, `EditOp::Reorient`) and built `FollowPolicy` from the session's `WiringPrefs` (`WK10`) via `prefs.follow_policy(invert_follow)` (`WK3`) in `crates/omnia-agent/src/ops.rs`, keeping full `follow_no_route {from, to, blocker}` (`BlockerDto`, including `Label`) propagation without mutating live documents (`AINV4`). Changes outside A2.2's Owns list (`crates/omnia-agent/src/ops.rs` and the schema files): `crates/omnia-agent/src/{preview.rs,service.rs}` (preview-id test, A2.2 parity/refusal tests, and `EditOp::{Move,Reorient}` updates in existing tests/proptest), `crates/omnia-bench/benches/agent.rs` (`EditOp::Move` literal update for workspace build), `crates/omnia-cli/tests/transcripts/atc-mcp-01.out.jsonl` (`tools/list` schema update), `docs/agent/{omnia-agent.md,evidence.md,CHANGES.md}` (contract drift check), and `mcp-plan.md` (§3 table, §9.2, §11.4a). Tests (`ops::tests::invert_follow_builds_inverted_follow_policy_for_move_and_reorient`, `schema::tests::a2_2_invert_follow_is_optional_and_defaults_to_false`, `service::tests::a2_2_tc_move_01_to_05_follow_and_invert_follow_match_omnia_doc`, `service::tests::a2_2_reorient_invert_follow_matches_omnia_doc`, `service::tests::a2_2_follow_no_route_round_trips_typed_blockers_without_mutating`, `preview::tests::preview_ids_are_deterministic_and_bind_every_input`, plus `BlockerDto::Label` in schema proptests) verify `TC-move-01`–`TC-move-05` parity (`content_eq` and `==` with `omnia-doc`), `reorient` follow/detach, and typed `follow_no_route` refusals across `validate`/`preview`/`apply`. Local checks on Windows: `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`, `cargo test -p omnia-agent -p omnia-cli`, `cargo check -p omnia-bench --bench agent`, `cargo deny check`, `python -m unittest discover -s .github/wiki -v`, `git diff --check`, Rule-1 scan clean; full workspace clippy/tests and bench clippy (`scene-counts,readback`) left to CI. No budget measured; no dependency added.

2026-11-30 A2.4 done — added read-only SVG rendering operation `render_svg` (`omnia_render_svg {doc_id, area?, theme}`) in `crates/omnia-agent/src/render.rs` (`INV6`, `K5`–`K8`, `AD8`, `AINV3`, `AINV5`, `AINV8`, `AINV11`). Parts render via `SymbolArt::write_svg` positioned and oriented with `Part::at` and `Part::orient`, alongside K5 wires, `Doc::junctions` dots, and XML-escaped/XML-1.0-sanitized part/pin/net labels (`U+FFFD` for XML 1.0 §2.2 illegal scalar values), with all colours formatted from `omnia-theme` tokens (`GRAPHITE` / `GRAY`) and zero colour literals in `render.rs`. Deviation from A2.4's Owns line (`render.rs` only): adding workspace crate `omnia-theme` and wiring the new catalog operation required also touching `Cargo.lock`, `crates/omnia-agent/Cargo.toml`, `crates/omnia-agent/src/{catalog.rs,lib.rs,service.rs}`, `crates/omnia-agent/src/schema/{json,mod,request,response,tests}.rs`, committed schemas under `crates/omnia-agent/schema/` (3 new files, 56 total), `crates/omnia-agent/tests/{render_svg.rs,golden/a2_4_graphite.svg,golden/a2_4_gray.svg}`, `crates/omnia-cli/tests/transcripts/atc-mcp-01.out.jsonl` (`tools/list`), `docs/agent/{omnia-agent.md,evidence.md,CHANGES.md}`, and `mcp-plan.md` (§9.3, §14). Tests cover byte-identical determinism across repeated runs and reverse-insertion order, committed golden SVGs in both themes, automated `INV6` colour-literal scanning over `render.rs` (including `Rgba` constructors), empty sheets, degenerate areas, XML escaping and XML 1.0 control-char sanitization, `AINV3` immutability, unknown symbols, and strict schema/error refusals. Local checks on Windows: `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`, `cargo test -p omnia-agent -p omnia-cli`, Python `ElementTree` XML parse checks, `cargo deny check`, `python -m unittest discover -s .github/wiki -v`, `git diff --check`, Rule-1 scan clean; full workspace clippy/tests and bench clippy (`scene-counts,readback`) left to CI. No budget measured; no external dependency added (workspace `omnia-theme` only).

2026-11-30 A2.3 done — added optional `with_wires: bool` (omitted / default `false` per `WQ4`) to `EditOp::Delete` (`delete`), mapping `with_wires` directly onto `Command::Delete { items, with_wires }` (`WD10`) in `crates/omnia-agent/src/ops.rs` and binding `with_wires` into `preview_id` via serialized operation bytes (`AINV2`). Changes outside A2.3's Owns list (`crates/omnia-agent/src/ops.rs` and the schema files): `crates/omnia-agent/src/{preview.rs,service.rs}` (`preview_id` test, `TC-del-01`–`TC-del-03` parity/undo/refusal tests, and `EditOp::Delete` updates in existing tests/proptest), `crates/omnia-cli/tests/transcripts/atc-mcp-01.out.jsonl` (`tools/list` schema update), `docs/agent/{omnia-agent.md,evidence.md,CHANGES.md}` (contract drift check), and `mcp-plan.md` (§2 table, §9.2, §11.4a). Tests (`ops::tests::with_wires_maps_to_delete_command`, `preview::tests::preview_ids_are_deterministic_and_bind_every_input`, `schema::tests::a2_3_with_wires_is_optional_and_defaults_to_false`, `service::tests::a2_3_tc_del_01_02_with_wires_omitted_false_and_true_match_omnia_doc`, `service::tests::a2_3_tc_del_03_junction_other_wires_merge_and_undo_restores_ids`, plus `with_wires` in schema and service proptests) verify omitted vs explicit `false` vs `true` in both Envelope and Arguments forms, `preview_id` distinction and mismatch refusal, `TC-del-01`–`TC-del-03` parity (`content_eq` and `==` with `omnia-doc`, including junction wire merges), `INV4`/`INV10` undo id restoration, and `AINV4` refusal without mutation. Local checks on Windows: `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`, `cargo test -p omnia-agent -p omnia-cli`, `cargo check -p omnia-bench --bench agent`, `cargo deny check`, `python -m unittest discover -s .github/wiki -v`, `git diff --check`, Rule-1 scan clean; full workspace clippy/tests and bench clippy (`scene-counts,readback`) left to CI. No budget measured; no dependency added.

2026-12-01 A3.1 done — added the transport-neutral, async-free step-function job model in `crates/omnia-agent/src/jobs.rs` and re-exported its public API from `crates/omnia-agent/src/lib.rs` (`mcp-plan.md` §11.5, §14, `AD2`, `AD4`, `AD6`, `AD8`, `AINV1`, `AINV5`, `AINV8`, `AINV13`, `CD18`, `D8`). Includes `JobProgress` (`Progress` alias with constructors), `JobPhase` helpers covering all six states (`queued`, `running`, `succeeded`, `failed`, `cancelled_by_client`, `cancelled_by_system`), lock-free first-writer-wins `CancelToken` and `CancelReason`, `ProgressSink` + `CallContext`, `DocTarget`, `StepJob` (`Send`) / `StepOutcome` / `JobOutcome` (`ReadOnly` vs single `Command` `Commit`), `run_job_steps`, and deterministic `BTreeMap`-backed `JobRegistry` (`j1`.. monotonic `JobId`s, `enqueue`, `enqueue_on_doc`, `enqueue_detached`, `mark_running`, `finish_detached`, `step_one`, `step_one_with_sink`, `run_to_completion`, `step_next`, `status`, `cancel`, `cancel_token`, `last_change`, `list`, returning `job_not_found` for unknown ids). Both synchronous registry steps and detached `D8` background completions share `finalize_execution`, checking cooperative cancellation before step 0, between steps, inside steps, and right before commit, then verifying document existence, `revision`, `DocLineage`, and `!gesture_active` before committing a single `Command` through `DocHost::apply`. Updated `mcp-plan.md` (§10.1, §11.5, §14) per rule 12 so the plan notes `A3.1` delivers `jobs.rs` while `A3.2` wires `omnia_job_status`, `omnia_job_cancel`, `CallContext`, and `poll_job` into `AgentService` and MCP. Tests in `crates/omnia-agent/src/jobs.rs` (`a3_1_*`, 10 tests including 64-case `proptest` across every cancel point) cover every state transition and terminal state, schema validation against `job_status.response`, cancellation at every step (before start, mid-step on `Continue`, intermediate, and after final step before commit) leaving the live `Doc` `==`, `stale_revision` on both revision change and divergent same-revision `DocLineage`, detached-vs-registry guards on `mark_running`/`finish_detached`, active gesture refusal, missing doc, command error, background thread `D8` execution, and `job_not_found`. Local checks on macOS: `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`, `cargo test -p omnia-agent -p omnia-cli`, `cargo test -p xtask` (`INV12`/`AINV8`), `cargo tree -p omnia-agent`, `cargo deny check`, `git diff --check`, and Rule-1 scan clean; full workspace clippy/tests and `omnia-bench` clippy left to CI. No budget measured; no dependency added. Next: A3.2 wires jobs, progress, cancellation, and subscriptions into `AgentService` and `crates/omnia-cli/src/mcp.rs`.

2026-12-01 A2.5 needs-human — prepared the frozen Orion repeat of A1.10 (`AB1`, `AB2`,
`AINV1`–`AINV12`) in `docs/measurements/A2.5/`. On arm64 at `d52c34b`, the 1,280-case
fork property, dependency check, 29 CLI tests and 141 agent tests across each of ten fixed
seeds passed, including the A2 parity tests, SVG goldens and `INV6` scan. Shell checks and
A1.10 summary replay passed. Formatting, scoped agent/CLI Clippy and deny passed. Both
standard Clippy invocations and workspace tests require CI because the local host could not
compile GPUI shaders without `metal`. No timing or heap samples were taken. Next: owner runs
`bash docs/measurements/A2.5/run.sh` on Orion and reviews the retained evidence under canvas
plan §2.1 before deciding the gate. See `docs/measurements/A2.5.md`.

2026-12-01 A2.5 needs-human — updated from main with the A3.1 log retained. The reviewed runner now verifies the reference CPU and DMI product before building, records tracked source hashes and build overrides, and handles an unavailable power-profile daemon. The invariant runner clears ambient property-test overrides. The reported 10× results remain evidence for the earlier revision; Orion certification is pending.

2026-12-01 A2.5 done — owner accepted the Orion campaign at `4db5783`. AB1 median run p99 was 0.153051 ms (0.092508–0.223181 ms); AB2 was 4.301479 ms (3.193685–4.884109 ms), with 3,170,004 B peak extra heap recorded against B9. Both latency thresholds and the 10× invariant suite passed. All 40 snapshots show AC and four performance governors. Raw evidence and replayable summary are retained under `docs/measurements/A2.5/attempt-VsQwDOI2/`.

2026-12-02 A3.2 done — wired the A3.1 job model over MCP (`mcp-plan.md` §10.4, §10.5, §11.5, §14, `AQ15`). In `crates/omnia-agent`: `catalog.rs` makes `job_status`/`job_cancel` available (all 20 operations now listed; removed the unused `later` helper), `service.rs` gives every session a `JobRegistry`, dispatches `job_status`/`job_cancel` (`job_not_found` for unknown ids), adds `handle_cx`/`handle_in_cx` taking a `CallContext`, `poll_job` (one step via the new `JobRegistry::step_next_with_sink`), `jobs_mut`/`job_status`/`list_jobs`, and cancels active jobs by system on session close; committed the six `job_status`/`job_cancel` schemas (62 files) via `OMNIA_BLESS_SCHEMAS=1`. In `crates/omnia-cli/src/mcp.rs`: `omnia://jobs/{job_id}` resource (read, list, template), job subscriptions in both eras (handshake `resources/subscribe`, stateless `subscriptions/listen`), `notifications/resources/updated` on job state/progress change and `list_changed` on job start, one job step polled per `tools/call` (D8 headless loop), and `_meta.progressToken` mapped to `notifications/progress` before the result. AQ15 asserted for every AK1 revision (no `capabilities.tasks` in 2025-11-25/2025-06-18 `initialize`, no tasks extension in 2026-07-28 `server/discover`). Tests: `a3_2_job_status_cancel_and_poll_job` (service), `a3_2_handshake_job_progress_cancel_and_updated` and `a3_2_stateless_job_listen_progress_and_cancelled_teardown` (MCP, in-process with an enqueued multi-step job, since no operation starts a job until A3.3), new exact transcripts `jobs-handshake`/`jobs-stateless`, and `atc-mcp-01` re-blessed (verified: only the two job tools added). Updated `docs/agent/omnia-agent.md` (job tools/resources active, counts 20/62/8) and `mcp-plan.md` §10.1/§14 per rule 12. Checks on macOS with the pinned 1.98.1 toolchain: `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`, `cargo test -p omnia-agent -p omnia-cli`, `cargo deny check`, `git diff --check`, Rule-1 scan — all pass. Full-workspace clippy/test left to CI: locally `omnia-bench`'s Windows/Linux-only plugin-surface spike fails clippy (dead code) and 3 `ek10_*` tests on macOS ("implemented for Windows and Linux only"), pre-existing and untouched by this change. No budget measured; no dependency added. Next: A3.3 (first long job).

2026-12-02 A3.2 review follow-up — corrected request cancellation, progress and idle job scheduling (sections 10.4 and 11.5, D8). The stdio reader routes cancellation to the in-flight tool call's token while the server owns dispatch and document commits. A job starter shares that token with the registry job. After the response, the headless loop advances jobs independently and sends resource updates, including document updates after a background commit. Added live-job transcript checks in both eras, an idle loop test, and session-close cancellation coverage. Marked job status read-only and idempotent and updated the catalog transcript annotations. The stdio input change also touches the CLI entry point, and token sharing extends the registry from A3.1. A3.3 still supplies the first production job starter. Pinned macOS formatting, agent and CLI Clippy and tests, dependency checks, and diff checks passed. Workspace and feature-enabled bench checks are left to CI. No dependency added or budget measured.

2026-12-03 A3.3 done — added explicit `apply_job` / `omnia_apply_job` using unchanged
AK2/AK3 limits and tier-1 policy (AD2, AD4, AD5, AD8, D8, AQ15). The job captures a fork and
wiring preferences, prepares commands in request order, validates the complete batch on the
fork, and returns one command for the registry's revision/lineage/gesture/cancellation-guarded
commit. Progress counts command preparation plus final validation; final validation and live
commit remain indivisible document commands, with no latency budget claim. Optional keys
replay the original queued response without re-enqueueing, including through request_status.
Added catalog/DTO/schema coverage (21 operations, 65 schema files), plan and agent-contract
alignment, and the JSON-lines idle/between-request job driver. Tests cover a 4,096-operation
batch and one undo, monotonic progress, property-generated cancellation boundaries, cancellation
during the final progress report before commit, stale targets, invalid batches, production MCP
calls in every AK1 revision, and idle JSON-lines input. Updated exact catalog transcripts;
their differences are the new tool, capability schema enum and stored-job-start schema.
Retained the schema regression seed found while adding keyed job responses.

Local validation on macOS with pinned Rust 1.98.1: `cargo fmt --all --check`,
`cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`,
`cargo test -p omnia-agent -p omnia-cli` (154 agent unit, 3 SVG, 29 CLI unit and 4 contract
tests), `cargo deny check`, and `git diff --check` passed. Both standard workspace Clippy
and feature-enabled bench Clippy stop on pre-existing unused
`authenticate_host_handshake` in `spike/plugin_surface.rs` on macOS.
`OMNIA_HEADLESS_CI=1 cargo test --workspace` stops on the three pre-existing `ek10_*`
plugin-surface tests reporting that the spike supports Windows and Linux only
(bench result: 67 passed, 3 failed, 1 ignored). These files are unchanged; standard Windows
checks remain for CI. Rule-1 scan passed for added prose and PR text. No dependency added,
no budget measured, and A3.4/Orion work not started. Independent review is required before merge.

2026-12-03 A3.3 independent review follow-up — addressed Sonnet review of 9be59c7.
Job starts now have a distinct document-scoped Output::JobStarted and JobStart schema
definition, restoring mandatory doc_id/revision in direct and stored responses and restoring
the existing strict keyed-success schema. Kept the property regression seed. request_status
uses explicit accepted status for job creation; clients must check job_status for commit
outcome. Replays retain the original job, including after cancellation/execution failure;
another attempt requires a new key/current revision, while pre-enqueue retryable failures
leave the key unused. Corrected all remaining key and gesture contract lists. Added initial
in-flight progress for request cancellation and per-document system cancellation on close.
Tests cover lost-reply recovery before/after cancelled, invalid and stale jobs, keyed conflict
and fresh attempts, missing start metadata, stale/gesture refusal before enqueue, close
isolation, production keyed MCP cancellation in all three revisions and end-to-end JSON-lines
batch progress and recovery. Queue/terminal-record limits remain unspecified in the plan;
this change introduces no new budget or threshold.
Validation after review fixes (macOS, pinned Rust 1.98.1): 158 agent unit + 3 SVG + 30 CLI
unit + 4 contract tests pass (195 total); formatting, targeted agent/CLI Clippy, dependency
checks and diff checks pass. Both standard Clippy variants still fail on unchanged
plugin-surface helpers (workspace reports constant_time_eq and authenticate_host_handshake);
headless workspace tests stop on its same 3 unsupported-macOS tests (67 pass, 1 ignored).
The prior head's Windows CI was green; updated-head Windows CI and independent recheck remain.

2026-12-03 A3.3 final recheck follow-up — retained the reviewer attribution per the owner's
2026-12-03 rule-1 update (#232). Fixed the remaining cancellation-isolation finding:
registry enqueues now create child tokens that observe parent cancellation without
propagating job/document cancellation back to the caller or sideways to sibling jobs.
Regression tests reuse one call token across documents for both close and job_cancel,
and verify explicit parent cancellation still reaches all children. Added direct DTO
decoder checks, plus schema/envelope checks, for both invalid accepted/applied pairings.
Corrected revision-guard, stored-success and retry comments: a pending or unsuccessful
job may leave the revision unchanged, so an unkeyed/evicted-key retry may enqueue again;
the final commit guard prevents applying the edit twice. No thresholds or budgets changed.
Validation (pinned Rust 1.98.1, macOS): all 197 targeted tests pass (160 agent unit,
3 SVG, 30 CLI unit, 4 contract), including the new cancellation-isolation cases and direct
status-pairing decoder checks. Targeted Clippy with warnings denied, formatting, dependency
checks and diff checks pass. Both standard Clippy variants still stop on unchanged
plugin-surface dead code, and headless workspace tests stop on its same 3 unsupported-macOS
tests (bench: 67 pass, 3 fail, 1 ignored). Updated-head Windows checks remain for CI.

2026-12-04 A3.4 needs-human — prepared the frozen Milestone A3 Orion gate campaign (`AB1`, `AB2`, `AINV1`–`AINV12`, Milestone A3 job/MCP/batch checks) in `docs/measurements/A3.4/` and `docs/measurements/A3.4.md`, following `docs/measurements/A2.5/`. Added `docs/measurements/A3.4/run.sh` (canvas plan §2.1 CPU-only preflight on Orion `i5-7300U` / `20HES0Y906` / AC / `performance` governor / clean checkout, builds and hashes uninstrumented `agent` and `agent-mem-probe` binaries, runs 10 rotating `AB1`/`AB2` passes with per-invocation power/governor/process snapshots, validates with `docs/measurements/A1.10/summarize.py`, and runs post-timing `invariants.sh`) and `docs/measurements/A3.4/invariants.sh` (`PROPTEST_CASES=1280` fork property, `AINV8` dependency check, `omnia-cli` unit/contract suite, and `PROPTEST_RNG_SEED=1001..1010` full `omnia-agent` suite). Local non-reference validation on `Apple M1 Max` (arm64, 32 GiB RAM, `macOS 27.2`, `AC Power`, pinned `Rust 1.98.1`) at `c2f0a7b`: `invariants.sh` passed all checks (`1` fork property in `32.47 s`, `1` `AINV8` check in `1.46 s`, `30` CLI unit + `4` contract tests, and `164` agent tests × `10` seeds = `1,640` agent test executions; log in `docs/measurements/A3.4/local-invariants-10x.txt.gz`). `bash -n`, `run.sh --help`, macOS preflight refusal (no `attempt-*` dir created), `summarize.py` byte-for-byte replay of `A2.5/attempt-VsQwDOI2/raw.tar.gz`, `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`, `cargo deny check`, `python3 -m unittest discover -s .github/wiki`, and `git diff --check` all passed; full-workspace Clippy, feature-enabled `omnia-bench` Clippy, and full-workspace/Windows tests are left to CI (untouched pre-existing macOS issues in `plugin_surface.rs`). No timed samples or Orion runs executed. Next: owner runs `bash docs/measurements/A3.4/run.sh` on Orion and reviews the retained evidence under canvas plan §2.1.

2026-12-05 A3.4 done — owner accepted the Orion `attempt-kDxl6xNm` campaign (run `2026-12-04` at clean `2244096a`; the only subsequent commit on `main`, `6708cf23` / PR #244 `U4.3`, changed UI small-size code in `crates/omnia-app/`, `ui-plan.md`, and `ui-roadmap.md` only, with zero changes to `omnia-agent`, `omnia-cli`, `omnia-doc`, `omnia-symbols`, `omnia-theme`, or the bench harness). Orion hardware and canvas plan §2.1 CPU-only conditions (`20HES0Y906`, Intel Core i5-7300U CPU @ 2.60GHz, 4 logical CPUs, 7.5 GiB RAM, Arch Linux kernel `7.2.7-arch1-1`, Rust `1.98.1`): 40/40 before/after snapshots confirm AC `Mains` online (`POWER_SUPPLY_ONLINE=1`), four `performance` governors, `power profile: unavailable`, and no user desktop apps open (retaining desktop background services including the file indexer); governors restored to `powersave` afterwards. `AB1` (`inspect_summary_10k`) median run p99 was `0.099417 ms` (range `0.088954–0.183867 ms`, threshold `< 5 ms`); `AB2` (`preview_move_100_10k`) median run p99 was `4.182550 ms` (range `3.077673–13.140229 ms`, threshold `< 25 ms`), with `3,170,092 B` (`3.02 MiB`; `9,768` allocs, open `doc_live_heap_bytes` `22,495,072 B` / `21.45 MiB`) peak extra tracked heap recorded against `B9` (`B9` certification requires the GUI sheet-open measurement). The 10× invariant suite passed with `0` failures across the `1,280`-case `Doc::fork` property (`1/1`), `xtask` `AINV8` check (`1/1`), `34/34` `omnia-cli` tests, and `164` `omnia-agent` tests (`161` unit + `3` SVG) × `10` seeds `1001`–`1010` (`1,640` agent executions), covering `AINV1`–`AINV12` and Milestone A3 guarantees (`A3.1`–`A3.3`). Local replay of `raw.tar.gz` through `summarize.py` matched `summary.txt` byte-for-byte. Retained the 4-file evidence under `docs/measurements/A3.4/attempt-kDxl6xNm/` and recorded it in `docs/measurements/A3.4.md`. Local checks (`summarize.py` replay, 40-snapshot and 10× invariant audits, `python3 -m unittest discover -s .github/wiki`, `cargo fmt --all --check`, `cargo deny check`, `git diff --check`, Hard Rule 1 scan) passed; workspace Clippy, `omnia-bench` Clippy (`scene-counts,readback`), and workspace tests are left to CI. Docs and retained evidence only; zero Rust or dependency changes.

2026-12-06 A4.1 needs-human — specified the Milestone A4 app-hosted architecture in `mcp-plan.md` section 11.6 (`11.6.1`–`11.6.6`), grounded against current `omnia-canvas`, `omnia-app`, `omnia-agent`, `omnia-cli`, and `omnia-theme` code on `origin/main` (`8fbb552`), covering `D7`, `D8`, `INV5`, `INV6`, `INV11`, `AD1`–`AD14`, `AINV1`–`AINV13`, `AQ4`, `AQ7`, `AQ10`, `UD3`, `UD5`, `UINV1`, `UINV6`, `UINV8`, `UINV12`, `UINV13`, and `plugin-plan.md` `ED11`/`EINV11`. Design summary: (1) `AgentHost` / `AppDocHost` (`11.6.1`, `A4.2`) binds `Workspace` tabs (`WeakEntity<Document>`) to monotonic `DocHandle`s, schedules bounded UI-thread turns between frames, takes `Doc::fork()` snapshots on the UI thread for `cx.background_executor()` compute with CoW fork drop before live commit and stale-revision/lineage drop on return, and syncs live edits via `Entity<Doc>` notification (`Document::sync`) + `OverlayView::on_doc_change` (`D7`); (2) shared `GestureGate` (`11.6.2`, `A4.2` & `E3.4`) defines all five blocking categories (`CanvasTool`, `RubberBand`, `InlineLabelEditor`, `CanvasNavigation`, `WorkspaceDrag`), refuses immediately with retryable `user_gesture_in_progress` and zero side effects/approval burn (`AINV9`, `AINV13`, `EINV11`), and excludes passive hover and `K13` view animations; (3) `AgentPreviewGhost` in `crates/omnia-canvas/src/overlay/agent.rs` (`11.6.3`, `A4.3`) stays protocol-free, renders added/moved/removed parts, wires, labels and `K6` junctions solely with existing `omnia-theme` tokens (`stage/snap`, `stage/select`, `stage/select-halo`, `stage/ink`, `stage/ink-secondary`, `mark/conflict`; `INV6`, `B10`) and notifies only `OverlayView` without touching `CachedSheet::hidden` (`0` `SheetView` paints, `INV11`); (4) `AgentApprovalDialog` (`11.6.4`, `A4.3`) enforces `Policy::app` in `Shell`'s `ModalLayer` (top-right inset over occluding scrim, `Reject` safe default focus, Tier-1-only memory-scoped session auto-approve per `AQ7`, wire `ApprovalEcho` never bypassing Tier-2/3 app prompts, FIFO queue capped at 64, pre-commit revision/lineage/gesture/root re-check, no auto-approve timeout); (5) local IPC bridge (`11.6.5`, `A4.4`, §12.2) specifies `--attach` on `omnia`, owner-only runtime paths with zero `/tmp`/`%TEMP%` fallback, fail-closed symlink/file-type/owner/permission token verification, `AK2`-capped length-prefixed JSON framing, constant-time 256-bit OS-CSPRNG token handshake, and disconnect/shutdown cleanup; (6) `11.6.6` gives the `HA4` sign-off checklist. Handoff seams for downstream tasks: `A4.2` will add small read-only gesture accessors (`OverlayView::has_active_gesture`, `SheetCanvas::has_active_gesture`, `Workspace::splitter_dragging`, `InstrumentLayer::is_dragging`) and `omnia-agent` dependency in `omnia-app/Cargo.toml`; `A4.3` will wire `OverlayView::set_agent_ghost` and `ModalKind::AgentApproval` in `shell.rs`; `A4.4` can reuse OS-native sockets/pipes/CSPRNG with zero new external crates. Docs only; no Rust, threshold, or dependency changes; nothing measured. Local checks on macOS (pinned Rust `1.98.1`): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test --workspace --exclude omnia-bench`, `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (35/35), `git diff --check`, and Hard Rule 1 scan all passed; `omnia-bench` Clippy (`scene-counts,readback`) and full-workspace Windows tests (including `omnia-bench` `ek10_*` Windows/Linux-only spike tests) are left to CI. Status set to `needs-human` awaiting owner sign-off at `HA4`.

2026-12-07 A4.1 done — Owner approved `HA4` on `2026-12-07`, accepting all five designed defaults in `mcp-plan.md` §11.6.6 (agent ghost visual grammar, approval dialog layout and `Reject` safe default, background-tab approval switching, shared `GestureGate` scope for `A4.2`/`E3.4`, and explicit `--attach` local channel with fail-closed token verification and `Roots::empty()` default). Milestone A4 implementation (`A4.2`, followed by `A4.3` and `A4.4`) is now unblocked. Docs only; no code, threshold, or dependency changes. Local checks on macOS (pinned Rust `1.98.1`): `python3 -m unittest discover -s .github/wiki` (35/35), `cargo fmt --all --check`, `cargo deny check bans licenses sources`, `git diff --check`, and Hard Rule 1 scan passed (`cargo deny check advisories` flags two pre-existing upstream `serde_json` advisories on `origin/main`, untouched here); full Rust build/clippy/test matrix left to CI.

2026-12-07 A4.2 done — New `crates/omnia-app/src/agent_host.rs`: `GestureGate`, `GestureBlockReason` (all five §11.6.2 categories), `AppDocHost` (a `DocHost` over `Workspace` tabs, using check-out turns) and `AgentHost` (`handle`, which runs one bounded UI-thread turn; `submit` and `pump_jobs`, which schedule one foreground task per turn, `D8`). Done-when (`AINV13`) is met by `ainv13_agent_mutation_during_a_part_drag_is_refused_and_the_revision_does_not_change`, a simulated-input test: during a real mouse drag of R1, `apply`, `apply_job` and `undo` are each refused with retryable `user_gesture_in_progress`, the revision stays 1, the `Doc` equals its pre-drag fork, no job is queued, and the drag survives; `validate` still answers (`AINV3`); after release the person's drag commits (revision 2) and the agent's retry succeeds. Other tests: `gesture_gate_names_each_simulated_gesture_and_ignores_hover` (hover, rubber band, middle-button pan, unanchored and anchored wire, dock splitter drag); agent commits update `Document` state and share undo history (`UINV6`, `AD5`); stale revision is refused (`AD4`); detach keeps tabs; `close` closes the agent's tab; a closed tab is `document_not_found`. Supporting read-only accessors outside the owned file, which the HA4 design hands to A4.2: `OverlayView::{has_active_gesture, has_active_tool_gesture}` (and `is_rubber_banding` made public), `SheetCanvas::{has_active_gesture, is_navigating}`, `Navigator::is_touch_gesturing`, `Workspace::splitter_dragging` (set by the splitter's drag start and end), and `InstrumentLayer::is_dragging`. A rubber band's pointer capture is counted as `RubberBand`, not `CanvasTool`. Plan conflict: UINV14 forbade `Doc::apply` in `omnia-app`, but §11.6.1 puts it in `AppDocHost`. The owner chose, on 2026-12-07, to amend UINV14 with one named exception; `ui-plan.md` was updated, and the `uinv14_*` scanner (`workspace.rs`) now allows exactly one call in `agent_host.rs` and still refuses every other. Deviations and open work, written into `mcp-plan.md` §11.6.1 "As built at A4.2": binding pre-existing tabs at session attach needs a public `omnia-agent` bind API (with A4.4); off-thread fork compute is not built (`validate`/`preview`/`apply` forecast run inside the UI-thread turn); the service does not gesture-gate `close`; resource notifications are left to A4.4. `omnia-agent` was not changed. No dependency added beyond the in-workspace `omnia-agent` path dependency of `omnia-app`. Nothing measured. Local checks on macOS (pinned Rust): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test --workspace --exclude omnia-bench`, `cargo deny check`. `omnia-bench` Clippy fails on this Mac with the same dead-code errors on unmodified `main` (Windows/Linux-only spike code); that and the Windows test run are left to CI. Rule-1 scan clean. Independent review not requested, by owner instruction for this task.

2026-12-07 A4.2 done — Addressed the PR #277 review (verdict: comment; all five findings were non-blocking and all are fixed). (1) Major: a turn is now panic-safe. `checked_out` runs the service under `catch_unwind`, always checks every `Doc` back in to its tab, and `turn` re-raises the panic only after that; test `a_panic_mid_turn_returns_every_doc_to_its_tab`. (2) The `unreachable!` in `AppDocHost::apply` is now an `internal` `AgentError`. (3) `splitter_dragging` is also cleared when a dock toggles (its splitter leaves without reporting a drag end) and in `Workspace::close_overlays`; test `closing_the_dock_mid_splitter_drag_clears_the_workspace_drag`. (4) `mcp-plan.md` §11.6.2 points to the as-built note that `close` is not yet gesture-gated. (5) The UINV14 scanner now pins its one allowed call to `fn apply` inside `impl DocHost for AppDocHost`, not just to the file. Both new tests were confirmed to fail with their fix removed. Local checks on macOS: fmt, Clippy (workspace without `omnia-bench`), and `omnia-app` and `omnia-canvas` tests; the rest is left to CI.

2026-12-07 A4.4 done — Implemented the fail-closed local channel bridge between `omnia-app` (`crates/omnia-app/src/agent_ipc.rs`) and `omnia-cli` (`crates/omnia-cli/src/bridge.rs`), with minimal wiring in `crates/omnia-agent/src/{lib.rs, service.rs}`, `crates/omnia-app/src/{lib.rs, agent_host.rs}`, and `crates/omnia-cli/src/{main.rs, call.rs, jsonl.rs, mcp.rs}` (`AD1`, `AD7`, `AD9`, `AD10`, `AD14`, `AK2`, `AK6`, `AINV8`, `AINV12`, `UINV14`, §§10.4, 11.6.1, 11.6.5, 12.2). Added `AgentService::{bind_doc, unbind_handle, mark_handle_saved, doc_id_for_handle, session_docs}` and `SessionId::as_u64` in `omnia-agent` so `AgentHost` binds pre-existing open `Workspace` tabs in tab order up to `AK6`, syncs open/close/save tab lifecycle, and emits `AgentHostEvent::{DocsListChanged, DocUpdated, JobUpdated}`. `agent_ipc.rs` creates owner-only runtime directories (`0700` on POSIX, protected owner-only DACL on Windows; zero `/tmp`/`%TEMP%` fallback), binds a Unix domain socket (`agent.sock`, `0600`) or Windows named pipe (`PIPE_REJECT_REMOTE_CLIENTS` + owner-only DACL), writes a 256-bit OS CSPRNG token (`/dev/urandom` / `BCryptGenRandom`) atomically into `agent.token` (`0600` / owner-only DACL), verifies `hello` in constant time on `AK2`-bounded `u32` big-endian frames (closing with no reply on mismatch/malformed/oversize), dispatches `request`/`cancel`/`subscribe`/`unsubscribe`/`ping` cleanly on the GPUI foreground executor (`Waker`-driven `AsyncQueue` in production; `TestScheduler`-safe polling in unit tests), keeps user tabs on disconnect while cancelling session jobs by system, and broadcasts `shutdown` and removes socket/token on app quit (`GlobalAgentIpc` in `lib.rs`). `bridge.rs` adds `--attach` and `--app-token-file PATH` (`--attach` mutually exclusive with `--root`, `--app-token-file` requires `--attach`), verifies runtime dir and token file fail-closed (`symlink_metadata` + `O_NOFOLLOW`/`fstat` on POSIX; `FILE_FLAG_OPEN_REPARSE_POINT` + `GetFileInformationByHandle`/`GetFileType`/`GetSecurityInfo` on Windows) refusing symlinks, non-regular files, wrong owners, and group/other access with exit `1` and no fallback/secret leak, and routes `call --attach`, `serve --attach`, and `mcp --attach` (`notifications/tools/list_changed` on attach/detach plus `progress`/`resource_updated`/`resources_list_changed`). Updated `mcp-plan.md` §§11.6.1 & 11.6.5 to mark A4.4 bind API and resource notifications built (`resources_list_changed {docs}`). Dependencies: reused already-locked `serde_json = "1"`, `libc = "0.2"`, and `windows-sys = "0.61"` (`Cargo.lock` adds workspace dependency edges only, zero new external packages/versions). Nothing measured (no budget/threshold changed). Local verification on macOS under pinned Rust `1.98.1`: `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test --workspace --exclude omnia-bench` (passing all workspace crates including 170 `omnia-agent` unit + 3 SVG tests, 285 `omnia-app` unit + `focus`/`navigation` tests, and 43 `omnia-cli` unit + 4 `contract` + 2 `sim_mcp` tests), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (35/35), `git diff --check`, and Rule 1 / zero-`#[allow]` scans all passed. `omnia-bench` Clippy/tests (pre-existing macOS `plugin_surface.rs` dead code) and Windows named-pipe/DACL verification are left to CI.

2026-12-07 A4.4 done — Addressed PR #280 review findings (all 8 Major + 5 Minor items) and Windows CI feedback (`0fd4652` follow-up). (1) `agent_ipc.rs`: `AsyncQueue::close()` now drains queued `UiCommand` items immediately outside the mutex so queued `UiCommand::Attach` waiters unblock on shutdown; `handle_connection` registers early `conn_shutdowns` handles before `read_frame` (aborting idle/pre-handshake connections without stalling `HANDSHAKE_TIMEOUT`) and hands off live clients to `WriterMsg::Shutdown` so `{"type":"shutdown"}` flushes cleanly; `ServerState::active_sessions` tracks every attached session so `AgentIpcHandle::shutdown_with_cx` (called by `on_app_quit` in `lib.rs`) and `run_ui_loop` exit close every remaining `AgentHost` session and cancel active jobs synchronously; `run_accept_loop` reaps finished `conns` handles per iteration; Windows `OwnerSecurity` uses 4-byte aligned `Vec<u32>` for `acl_buf`; Windows `PlatformListener::accept` waits on `GetOverlappedResult(..., 1)` after `CancelIoEx`; Windows `PlatformStream` checks `conn_stop_event` / `stop_event` and waits on `WaitForMultipleObjects` in both `Read` and `Write`; Windows `ensure_owner_only_dir` requests `WRITE_DAC` on its single verified `CreateFileW` handle (eliminating the second open) and Unix `ensure_owner_only_dir` uses `libc::fchmod` + re-`fstat` on the `O_NOFOLLOW` descriptor. (2) `bridge.rs`: added manual-reset `stop_event` + `WaitForMultipleObjects` + `shared.closed` read guard to prevent `BridgeClient::drop` deadlock; restricted Windows pipe suffixes strictly to `<16 hex>-<u32 pid>`, opened pipes with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, and verified pipe owner/DACL (`SE_KERNEL_OBJECT`); verified Unix sockets are `agent.sock` on the same `(st_dev, st_ino)` parent directory as `agent.token`; added `#[cfg(windows)]` fail-closed token/dir and named-pipe round-trip tests (also resolving the Windows `--all-targets` `ping`/`TEST_TOKEN`/`temp_dir` dead-code error). (3) `mcp.rs`: moved `ack.send(())` before `self.process(...)` in `run_attached_events` so bounded 1-line stdin lookahead delivers mid-call `notifications/cancelled` (`bridge.cancel(ipc)`) while a `tools/call` is pending, and pruned closed `doc_id` URIs from `stateless_listeners[*].resource_subscriptions` in `apply_welcome_docs`. (4) `agent_host.rs` & docs: cleaned up orphaned `AppDocHost::slots` entries when `bind_doc` fails (`AK6`), derived `AttachedDoc::dirty` from `doc_ref.is_modified(cx)` (`UINV6`), corrected `DocsChanged` -> `DocsListChanged`, and noted `Policy::headless(Roots::empty())` pending `A4.3` in `mcp-plan.md` §11.6.1. Added regression tests (`a4_4_shutdown_unblocks_queued_attach_prehandshake_and_cancels_active_session_jobs`, `a4_4_serve_attached_forwards_in_flight_cancellation_and_prunes_stateless_subs`, Unix/Windows endpoint checks). Local verification on macOS under pinned Rust `1.98.1`: `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test --workspace --exclude omnia-bench` (170 `omnia-agent` unit + 3 SVG; 286 `omnia-app` lib + 1 bin + 11 `focus` + 6 `navigation`; 44 `omnia-cli` unit + 4 `contract` + 2 `sim_mcp`), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (35/35), `git diff --check`, and Rule 1 / zero-`#[allow]` scans all passed; `omnia-bench` and Windows CI checks remain for CI.

2026-12-08 A4.3 needs-human — Implemented agent preview ghosts (`crates/omnia-canvas/src/overlay/agent.rs`) and interactive in-app approval dialog and tier coordinator (`crates/omnia-app/src/approval.rs`) per `mcp-plan.md` §§11.6.3–11.6.4 and §12.2 (`B10`, `D4`, `D7`, `D8`, `INV6`, `INV7`, `INV11`, `AD7`, `AD14`, `AQ7`, `AQ10`, `AINV9`, `AINV13`, `UD3`, `UD5`, `UINV1`, `UINV11`, `UINV12`, `UINV13`, `UINV14`). Canvas ghosts: protocol-free `AgentGhostPart`/`AgentGhostMovedPart`/`AgentPreviewGhost` rendered in two `window.paint_layer` passes inside `OverlayLayer::paint` using existing `omnia-theme` tokens (`stage/snap`, `stage/ink`, `stage/select`, `stage/select-halo`, `stage/ink-secondary`, `mark/conflict`), device-pixel-snapped quads, `CachedSheet` sprites (`Window::paint_svg`), and `CachedSheet::text_cache()` (`TextCache::paint_agent_ghost_labels`); `OverlayView::set_agent_ghost` notifies only `OverlayView` (`0` `SheetView` repaints, `INV11`) and never mutates `CachedSheet::hidden`; clears on `on_doc_change` revision/lineage mismatch and `set_document`; 3 canvas tests (`inv11_agent_ghost_never_repaints_sheet_or_mutates_hidden`, `b10_warm_agent_ghost_paint_makes_zero_omnia_allocations`, `stale_ghost_clears_on_doc_change_mismatch_and_set_document`) pass with 0 warm Omnia heap allocations and 0 `SheetView` paints. App approval & policy: `app_policy(roots)` gates Tier 1 (`Apply`, `ApplyJob`, `Undo`, `Redo`), Tier 2 (`WriteFile`), and Tier 3 (`OverwriteFile`, dirty `DiscardUnsaved`), ignoring wire `ApprovalEcho` and leaving `discard_unsaved: false` refused without a dialog; two-phase off-thread fork preview (`omnia_agent::preview::run`, keeping `AppDocHost::apply` the sole `Doc::apply` under `UINV14`), `build_preview_ghost_for` with `K6` junction diffs, `AgentApprovalDialog` anchored in `ModalLayer` (`ModalPlacement::TopRightInset`, `16 px` margin, `Reject` safe default focus, inert `AD14` data strings, Tier-3 `mark/conflict` styling, memory-only unchecked-by-default `"Approve undoable edits for this session"` checkbox per `AQ7`, contrast declarations registered under `"approval"` in `theme.rs`), FIFO `ApprovalQueue` capped at `MAX_PENDING_APPROVALS = 64` with background-tab switching, active-gesture hold (`GestureGate`), urgent-modal deferral (`CloseDirty`/`FileError`), quit cleanup, live revision/lineage/tab-close/cancellation dismissal, pre-commit `Roots`/`FileExists` re-checks, `AINV9` post-success grant consumption, and 7 end-to-end app tests. Added `crates/omnia-app/tests/agent_approval_golden.rs` (`12` golden shots across `GRAPHITE`/`GRAY` and scale factors `1.0`/`1.25`/`1.5`, Tier 1 and Tier 3); verified 12 diagnostic renders locally on macOS (`render_to_image`) and removed temporary macOS PNGs before commit (`AGENTS.md` Rule 3). Note (`mcp-plan.md` §11.6.4): `undo`/`redo` open without ghosts because `Doc::fork()` resets history. Checks on macOS (`rustc 1.100.1` Homebrew): `cargo fmt -p omnia-canvas -p omnia-app -p omnia-theme --check`, `cargo clippy -p omnia-canvas -p omnia-app -p omnia-theme --no-deps --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app -p omnia-canvas -p omnia-theme -p omnia-agent -p omnia-doc -p omnia-cli -p xtask` (all non-skipped tests pass; `omnia-app`: 289 lib + 1 main + 11 focus + 6 navigation pass, 7 window/golden targets skipped under `OMNIA_HEADLESS_CI=1`; `omnia-canvas`: 240 lib + 2 sheet_alloc + 3 sheet_text_alloc + 2 doc-tests pass, 3 window targets skipped; `omnia-theme`: 4 inv6 + 3 tokens pass), `cargo deny check bans licenses sources`, `python3 -m unittest discover -s .github/wiki` (35/35), `git diff --check`, and Hard Rule 1 scan passed. Workspace-wide `clippy` with `rustc 1.100.1` hits pre-existing `clippy::needless-bool` in untouched `omnia-agent/src/files.rs` and `omnia-plugin/src/trust.rs`; `omnia-bench` clippy and Windows golden PNG capture remain for Windows/CI (`needs-human`).

2026-12-08 A4.3 needs-human — Addressed all 6 Major and 5 Minor findings from PR #282 independent review (`approval.rs`, `agent_host.rs`, `agent_approval_golden.rs`). (1) Major 1 (`AINV13`): Phase-1 entrypoints (`spawn_apply_approval`, `spawn_apply_job_approval`, `spawn_history_approval`) now check `service.host().gesture_active(handle)` immediately before computing, enqueueing, or starting a job and fail retryably with `user_gesture_in_progress` when the target tab or a `WorkspaceDrag` has an active gesture, while preserving cross-tab gesture deferral when another tab holds the gesture. (2) Major 2 (`AQ7`): removed live `set_session_tier1_auto_approve` mutation on `SessionAutoApproveChanged`; `session_auto_approve` now applies only on `ApprovalDecision::Approve`. (3) Major 3: added `closed: bool` + `Drop` wakeup on `OneshotSender<T>` so dropped senders wake `OneshotReceiver` (`None`) instead of hanging; `present_approval_item` now returns `bool`, settling `DocumentNotFound` and advancing the FIFO queue when `target_document.upgrade()` returns `None`. (4) Major 4: `spawn_apply_job_approval` settles the detached job with `ExecutionStop::Failed(err)` when `issue_tier1_challenge` fails. (5) Major 5 (`AINV7`): `spawn_apply_job_approval` receives `wire_key` and records `JobStarted` / non-retryable Phase-1 errors in `terminal_cache`; `spawn_apply_approval`, `spawn_history_approval`, `spawn_save_approval`, and `spawn_close_approval` record all Phase-1 non-retryable errors and settled non-retryable error items in `terminal_cache` via `sessions.entry(session).or_default()`. (6) Major 6 (`AD7`): split approved internal execution into `pub(crate) fn AgentHost::handle_internal`; public `AgentHost::handle` now refuses app-policy gated mutations (`Apply`, `ApplyJob`, `Undo`, `Redo`, `Save`, dirty `Close`) synchronously with `UnsupportedInMode` while `submit`/`submit_with_cancel` stay gated. (7) Minors 1–4: added `drop_tier1_challenge` (`tier1_store.consume(...)`) on rejection/cancellation/staleness/failure, removed dead `DivLabelSizeExt` and `.font_size_label()`, updated `render_session_checkbox` to mouse-down/mouse-up inside bounds (`on_mouse_up` / `on_mouse_up_out`), and changed `agent_approval_golden.rs` prompts from `DocId(0)` to `DocId(1)`. Added 6 targeted regression tests in `approval::tests` covering Majors 1–6 and Minors 1 & 3 (all 13 `approval::tests` pass). Validation on macOS using pinned `rust-toolchain.toml` `rustc 1.98.1` (`export PATH=$HOME/.cargo/bin:$PATH`): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-canvas -p omnia-app` (`omnia-app`: 295 lib + 1 main + 11 focus + 6 navigation pass, 7 window/golden targets skipped; `omnia-canvas`: 240 lib + 2 sheet_alloc + 3 sheet_text_alloc + 2 doc-tests pass, 3 window targets skipped), `OMNIA_HEADLESS_CI=1 cargo test -p omnia-theme -p omnia-agent -p omnia-cli -p omnia-doc -p xtask` (`omnia-theme` 4+3, `omnia-agent` 169+3, `omnia-cli` 36+4+2, `omnia-doc` 257+38 with 1 ignored, `xtask` 21 pass), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (35/35), `git diff --check`, zero `#[allow]`/`#[expect]`, and Hard Rule 1 scan passed. `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings` still hits the pre-existing untouched `plugin_surface.rs` dead-code error (`constant_time_eq`, `authenticate_host_handshake`) on macOS; `Windows` golden PNG capture (`agent_approval_golden.rs`) and CI remain (`needs-human`).

2026-12-08 A4.4 done — Merged `origin/main` (PR #282 `A4.3`) and wired `A4.3` app-mode approval and preview ghosts with the `A4.4` local channel bridge (`crates/omnia-app/src/{lib.rs, agent_host.rs, approval.rs, agent_ipc.rs}`, `mcp-plan.md` §11.6.1): `open_shell_window` now constructs `AgentHost` with `approval::app_policy(Roots::empty())` and `host.set_shell(shell.downgrade(), cx)`; `AgentHost::handle_with_cx` preserves `AD7` synchronous refusal of gated mutations while routing `Form`-aware requests through `handle_internal_with_cx` (preserving `JobCancel` approval cancellation, `after_save` cursor/modified sync, and `AgentHostEvent` emission); `AgentHost::detach_session` removes `attached_sessions` and populates `keep_on_detach` for multi-client safety; `agent_ipc.rs` detaches sessions via `AgentHost::detach_session` (dismissing open modals/ghosts on disconnect and shutdown), spawns `AgentHost::submit_with_cancel` asynchronously when `Tier::Edit != Allow`, and queues `UiCommand::SweepCancelled` -> `AgentHost::sweep_cancelled_approvals` on incoming `cancel` frames; updated `mcp-plan.md` §11.6.1 to reflect the wired app policy. Added `a4_4_a4_3_ipc_app_mode_approval_cancel_and_detach_clear_ghosts` covering IPC `apply` approval commit, IPC `cancel`, and disconnect ghost/modal cleanup. Local verification on macOS under pinned Rust `1.98.1`: `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test --workspace --exclude omnia-bench` (170 `omnia-agent` unit + 3 SVG; 300 `omnia-app` lib + 1 bin + 11 `focus` + 6 `navigation`; 240 `omnia-canvas` + alloc tests; 44 `omnia-cli` + 4 `contract` + 2 `sim_mcp`), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (35/35), `git diff --check`, and Rule 1 / zero-`#[allow]` scans all passed; `omnia-bench` and Windows CI checks remain for CI.

2026-12-08 A4.3 done — Captured and committed the 12 Windows golden baseline PNGs under `tests/golden/shell/agent-approval-{,tier3-}{graphite,gray}-{100,125,150}.png` (`1440×900`, `1800×1125`, `2160×1350`) on a Windows development machine (`Microsoft Windows 11 Home 10.0.26300`, `Intel Core i7-14650HX`, `NVIDIA GeForce RTX 5060 Laptop GPU` / `Intel UHD Graphics`, pinned `rustc 1.98.1`; non-reference machine for budgets, authoritative Windows golden render per `AGENTS.md`). Generated with `OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test agent_approval_golden`, then verified on a clean compare run (`cargo test -p omnia-app --test agent_approval_golden`): `12/12` matched with `0` differing pixels and largest channel difference `0` across all 12 images. Visually inspected all 12 PNGs: both `GRAPHITE` and `GRAY` themes render cleanly across `1.0`, `1.25`, and `1.5` scale factors with crisp `TopRightInset` approval cards, unchecked Tier-1 session checkbox, Tier-3 `mark/conflict` destructive styling, and added/moved/removed canvas preview ghosts without clipping or overlap. Flipped `A4.3` from `needs-human` to `done` (unblocking `A4.5`, since `A4.4` is already `done`). Zero Rust or dependency changes; nothing timed. Local checks: `cargo test -p omnia-app --test agent_approval_golden` (12/12 matched), `cargo fmt --all --check`, `cargo clippy -p omnia-app --test agent_approval_golden -- -D warnings`, `cargo deny check`, `python -m unittest discover -s .github/wiki` (35/35), `git diff --check`, and Rule-1 scan all passed; full workspace Clippy, `omnia-bench` Clippy (`scene-counts,readback`), and full workspace tests are left to CI.

2026-12-08 A4.5 needs-human — Implemented the `--agent-load` option of `bench run` (`crates/omnia-bench/src/agent_load.rs`, wired in `lib.rs`, `harness.rs`, `main.rs`; moved in-workspace `omnia-agent` from `[dev-dependencies]` to `[dependencies]` in `crates/omnia-bench/Cargo.toml`) and prepared the frozen one-command Orion `AB3` campaign (`docs/measurements/A4.5/{gate.py, test_gate.py, owner-run.sh}` and `docs/measurements/A4.5.md`) for human checkpoint `HA5` (`B3`, `B5`, `B9` on `1k` under 1-batch/s app-mode agent load). `--agent-load` mounts the real app-mode stack (`Shell` + `Workspace` + `Document` + `SheetCanvas` + `OverlayView` + `AgentHost` with `approval::app_policy(Roots::empty())` and `AQ7` Tier-1 session auto-approve, public APIs only), drives continuous pan or zoom on every frame, and submits one deterministic multi-operation `apply` batch every `1,000 ms` through `Request::from_slice` -> `AgentHost::submit` (UI-thread `Doc::fork()` + `GestureGate`, background `preview::run`/`diff::diff`/ghost build, UI-thread `Doc::apply` commit + `Document::sync` + `OverlayView::on_doc_change`) -> `Response::to_json`, emitting standard `build_run_report` JSON with `diagnostic_trace` and `agent_load` exercise stats. Non-reference Windows release diagnostics (`ASUS TUF Gaming F16 FX608JMR`, `Intel Core i7-14650HX`, `Intel UHD Graphics` `32.0.101.7088`, Windows 11 `26300`, `1536×864` @ `1.25x` / `165 Hz`, AC `Silent`, pinned `rustc 1.98.1`; certifies nothing): `1k-pan --agent-load` `frame_ms` p99 `2.179 ms`, max `3.332 ms`, `memory_mb` `106.63 MB`, `4/4` warm-up + `4/4` measured batches (`Δrev=4`, latency p50 `1.146 ms`, p99 `3.238 ms`, `0` missed refreshes, `warnings=[]`); `1k-zoom --agent-load` `frame_ms` p99 `1.350 ms`, max `1.528 ms`, `memory_mb` `178.61 MB`, `4/4` + `4/4` batches (`Δrev=4`, latency p99 `1.164 ms`, `warnings=[]`); traced `180+180` run passed `T1.6/attribute.py` trace usability (`startup_draws=5`, `drawn=180`, `journal_lost=0`, `0` untraced). Set `A4.5` to `needs-human` awaiting `HA5` on Orion (`bash docs/measurements/A4.5/owner-run.sh` after merge).

2026-12-08 A4.5 done — Certified `AB3` (`HA5`) on the Orion reference machine (`orion-laptop`, Intel Core i5-7300U CPU @ 2.60 GHz, Intel HD Graphics 620 KBL GT2 hardware Vulkan / `Mesa 26.2.3-arch1.1`, Linux `7.2.7-arch1-1`, KDE Wayland, native `eDP-1` `1920×1080 @ 60.008 Hz`, AC power, `performance` governor on all 4 CPUs restored automatically to `powersave` on exit) via `docs/measurements/A4.5/owner-run.sh --remote` on clean `origin/main` `02e71a4` (release `omnia-bench` binary SHA-256 `56d33a956d563010b22f3d346ab2d5943bd3dcaf89cf2e25e40db8cfc7e2b950`, unlocked Wayland session, fullscreen `OMNIA_BENCH_FULLSCREEN=1`, T3 Code and all coding agents closed, remote `tailscaled`/SSH and absence of a separate compositor focus query disclosed with no polling during the timed window). Frozen `gate.py` returned `pass` (exit `0`) across all 40 runs (10 rotating interleaved repetitions × 2 cases × 2 scales, `0` warnings, `0` failed batches, `0` over-limit `1.5R` intervals across all 40 runs): `100%` (`1920×1080`) `1k-pan-agent` `B3` p99 `2.605 [2.538, 2.730] ms` (`< 16.7`), `1.5R` `10/10`, `B5` max `3.635 ms` (`<= 33.3`), `B9` `102.951 [101.824, 103.492] MB` (`< 300.0`), `9`–`10` batches/run, batch lat p99 `5.029 [1.704, 5.134] ms`; `100%` `1k-zoom-agent` `B3` p99 `2.610 [2.503, 2.662] ms`, `1.5R` `10/10`, `B5` max `3.004 ms`, `B9` `110.928 [108.469, 112.195] MB`, `10` batches/run, batch lat p99 `3.656 [2.398, 5.188] ms`; `125%` (`1536×864`) `1k-pan-agent` `B3` p99 `2.109 [2.046, 2.191] ms`, `1.5R` `10/10`, `B5` max `2.345 ms`, `B9` `101.504 [100.695, 102.676] MB`, `9`–`10` batches/run, batch lat p99 `2.918 [1.529, 4.848] ms`; `125%` `1k-zoom-agent` `B3` p99 `2.119 [1.915, 2.189] ms`, `1.5R` `10/10`, `B5` max `2.621 ms`, `B9` `111.978 [109.227, 112.488] MB`, `10` batches/run, batch lat p99 `4.543 [2.507, 5.956] ms`. Archived full Orion evidence under `docs/measurements/A4.5/orion-2026-12-08/` (with `raw-reports.tar.xz` verified byte-for-byte via `gate.py summarize`), updated `docs/measurements/A4.5.md`, marked `A4.5` `done` (`HA5` certified; Milestones `A0`–`A4` complete, `A5` remains gated on `HA3`). Independent review by Codex (`gpt-6.2-sol`) found zero P0/P1 issues; addressed the P2/Nit disclosure and wording notes (`A4.5.md` and this log entry). Zero Rust or dependency changes. Local checks: `gate.py summarize` replay, `python3 -m unittest discover -s docs/measurements/A4.5` (9/9), `python3 -m unittest discover -s .github/wiki` (35/35), `cargo fmt --all --check`, `cargo deny check`, `git diff --check -- docs/measurements/A4.5.md mcp-roadmap.md` (verbatim `conditions.txt` retains `owner-run.sh`'s trailing space on line 3), and Rule-1 scan passed; full Rust clippy/test matrix left to CI.

2026-12-26 A6 proposed — Wrote the agent side of the owner-requested Agent dock proposal: AD15 (PROPOSED, amends HA4 items 2 and 3), mcp-plan.md 11.6.7, AK9, AINV14, AINV15, ATC-panel-01 to ATC-panel-06, AQ16 to AQ19, tasks A6.0 to A6.5 and checkpoints HA6 and HA7. The layout is ui-plan.md UD25 and milestone U8. Reading the code for it found a gap against AQ7: once auto-approve is on, no control turns it off except detaching. A4.6 is a separate task for that and does not wait for HA6. It also found that app mode has no roots, so an attached agent can never open or save a file (AQ18). A second pass the same day added mcp-plan.md 11.6.8, AINV16, ATC-diff-01 to ATC-diff-05 and A6.6: the preview does not name added parts and does not say what a value changes to, and a selected part looks like a changed one, so the owner asked for the selection outline to be hidden while an edit waits. A6.0 is `needs-human`; 11.6.3, 11.6.4 and HA4 stand until HA6 is signed. Documentation only: no code changed and no cargo check was run.

2026-12-26 A6.0 done (`HA6` signed 2026-12-26; AD15, 11.6.8, AQ16 to AQ19) — Owner approved edit approvals in the Agent dock (AD15, 11.6.7) and the clearer previews (11.6.8), and answered AQ19 yes: A4.6 goes in before the `0.1.0` tag, as an exception to the `UQ17` freeze for that task only. AQ16, AQ17 and AQ18 keep their defaults. 11.6.6 records what HA4 items 2 and 3 become. The rest of A6 waits for the tag (ui-plan.md UQ31). Documentation only: no code changed and no cargo check was run.

2026-12-26 A6 plan review (AD15, 11.6.7, 11.6.8, A4.6, #402) — Independent review by GPT-6.3 Astra found four P1 and six P2 issues; all were checked against the source and fixed here and in ui-roadmap.md. A press binds to `pending_id`, not the per-session `approval_id`. The log offers Undo only for a commit that pushed a history entry, because a no-op leaves the person's cursor in place. U8.5 depends on A6.2, which removes a cycle in the table. The mockup accepts only known URL values. A4.6 owns `shell.rs`; AINV16 leaves out undo and redo; A6.1, A6.6 and A6.3 are serialised on `approval.rs`; parked requests stay live; UINV12's changes are staged. New: ATC-panel-07 to ATC-panel-09 and ATC-diff-06, and the status bar names the selection while its outline is hidden. A re-check confirmed all ten and found three P2 task gaps, also fixed: U8.1 owns the panel-toggle render tests in `shell.rs`, A6.1 passes the client kind on from `agent_ipc.rs`, and scenarios that need the dock's own controls run in U8.5 and A6.3. Documentation and mockup only: no code changed and no cargo check was run.

2026-12-26 A4.6 done (AQ7, AQ19, UD3, UINV3, UINV5) — Added Tools > "Ask Before Agent Edits" (`tools.ask_before_agent_edits`), enabled only while a session has auto-approve on. It clears the flag for every session and cannot turn it on. `AgentHost` notifies when the flag changes, and `Shell` observes it and feeds `CommandState::agent_auto_approve`. Clearing also unticks an open edit dialog's checkbox, so approving that edit does not turn the flag back on. Edits still queued ask when they reach the front; the commit step is one synchronous turn, so a clear cannot land inside it. Three simulated-input tests in `approval.rs` cover the done-when list, and they fail when the clearing is removed. Deviation: `tests/focus.rs` was added to Owns, because the UINV3 walk must reach every registry action; it now walks Tools with the flag off and on. No golden opens the Tools menu, so RC3 has nothing to recapture for this. Local checks on macOS (pinned toolchain, certifies nothing): fmt, both Clippy runs, `cargo deny check` and all non-golden tests pass. The golden suites fail on macOS with the same per-image differences on `origin/main` `49086c14`, so they are left to Windows CI. Mcp-plan.md 11.6.4 and 11.6.7 and ui-plan.md are updated.

2026-12-26 A4.6 review (#404) — Independent review by GPT-6.3 Astra found one P2 issue, confirmed and fixed: `Shell` only observed later changes, so a session with auto-approve on before `AgentHost::set_shell` left the menu item disabled. `set_shell` now passes the current flag to `Shell`. Normal startup attaches `Shell` before the local channel opens, so it was not affected. New test: `ask_before_agent_edits_is_enabled_when_the_shell_attaches_late`, which fails without the fix.

2026-12-28 A6.1 done (`AD8`, `AD14`, `AD15`, `AK9`, `AINV5`, `AINV15`, `UINV9`; ATC-panel-09 on the log's data) — New `agent_activity.rs`: `AgentHost::session_views` (client kind, state, auto-approve, waiting count, in attach order), `AgentHost::activity` (newest first, 200 entries, in memory) and `AgentHost::activity_undo_target`, which reads the live document each time, so U8.5 can ask again after showing the tab. `AgentHost` opens a log item when it takes a request and closes it with the outcome; a job's item stays open until the job ends, which is also what "Working" means. `AppDocHost::apply` records a commit only when `history_cursor` moved, so a no-op, a replay, an undo and a redo never offer Undo. An undone entry says so until a redo brings the edit back; cursors are never reissued, so an edit made after the undo is told apart from a redo. The handshake's client kind now reaches `open_attached_session`. Rules the plan left open are written into 11.6.7: which reads join, jobs, replays, no-ops, and that malformed input is not logged. Deviations: one line of `omnia-bench/src/agent_load.rs` changed, because `open_attached_session` takes the client kind; `chrono` 0.4 (MIT or Apache-2.0) is now a direct dependency of `omnia-app` for local time, already in `Cargo.lock` through GPUI, so no crate is added. Tests: 14 in `agent_activity.rs` and one over the local channel; eight mutations of the rules above each fail at least one. Nothing is drawn. Local checks on macOS (certifies nothing): fmt, both Clippy runs, `cargo deny check` and all non-golden tests pass; the ten golden suites that fail on `main` on this machine are left to Windows CI.

2026-12-28 A6.1 review (`AINV15`, 11.6.7, #421) — Independent review by GPT-6.2 Sol of `cad42fbc` found no P1, four P2 and one P3. Four are fixed, each with a test: a replay dropped before it ran left its session "Working"; dropping an apply before it ran cancelled other requests that shared its token, a regression from this task, so request cancellation is again as it was and only the log item is closed; observers were not told when a session began waiting behind another session's dialog; and a cancelled retry was logged as "Already answered". Not changed: if one update undid an edit and made another, the log would miss the undo and not mark the entry undone. Nothing in the app does that, and Undo is still refused, because that check reads the live document.

2026-12-28 A6.2 done (`AD14`, `AK9`, `AQ17`, 11.6.5, 11.6.7; ATC-panel-06 through the host's call) — First check passed: `bridge.rs` is byte-identical in `0.1.0-pre.1` to `0.1.0-pre.5` and on `main` before this task, and that code served both attach tests with `features` in `welcome` and `reason` in `shutdown`. `welcome` now lists `features: ["client_info"]`; the bridge sends the client's name once, only to an app that lists it, from `initialize` or from the first stateless request that carries one. `SessionView` has `name` and `title()`. `AgentHost::disconnect_session` emits `DisconnectedByUser` and then detaches, so the client gets the reason as its last frame, whatever was in flight is cancelled and every tab stays open. Two gaps closed on the way: a disconnect during attach still closes the connection; and a request sent just as the channel closes is refused with the reason instead of being able to wait forever. Rules the plan left open are written into 11.6.7. Deviation: `agent_activity.rs` changed too, because the session view lives there; `SessionView` is no longer `Copy`. A4.4's token and handshake checks are unchanged. Found, not fixed: `omnia mcp --attach` does not exit when its client closes standard input, because the thread that forwards app events keeps the server's queue open; a client that does not also kill the process leaves a session attached until the person disconnects it or the app quits. It predates this task and needs its own fix. Tests: five in `omnia-cli` and four over the local channel. Local checks on macOS (certifies nothing): fmt, both Clippy runs, `cargo deny check` and 2198 tests pass; the ten golden suites that fail on `main` on this machine are left to Windows CI.

2026-12-28 A6.2 review (11.6.5, 11.6.7, #422) — Independent review by GPT-6.2 Sol of `6463c703` found no P1, two P2 and three P3. All five are fixed, each with a test: a disconnect that arrived before `omnia mcp --attach` had started listening for app events left it running; a client that stopped reading could hold its connection, and the app's exit, for as long as it liked, so every close now cuts it after one second (on Windows by disconnecting the pipe, which is what releases a waiting flush); a request cut off while it was being written reported a socket error instead of the reason; a refused stateless request could give its name to the handshake that followed; and the tests now hold each `welcome` to a frozen copy of the released bridges' rules. The stalled client could already block the app's exit before this task.

2026-12-28 A6.2 re-check (11.6.5, 11.6.7, #422) — GPT-6.2 Sol re-checked the fixes at `df803f8f`: no P1, one P2 and three P3, all fixed. App exit now also cuts a connection that is still waiting for its client to read `welcome`. A refused stateless request gives no name after the era is chosen either. A Windows write that finished just as it was being cancelled is no longer sent twice, which predates this task. The test for cutting a pipe now reads far enough to know that the writer has reached the flush, and the tests parse every frame as strictly as a bridge does.

2026-12-28 Fix: `omnia mcp --attach` exits when its client closes standard input (11.6.5) — The gap logged under A6.2. The reader thread stopped at end of input, but the thread that forwards app events kept the server's queue open, so the process and its session stayed until the person disconnected it or the app quit. The reader now queues an explicit end-of-input event behind the last line, so requests already sent are still answered, as they are headless. `serve --attach` and `call --attach` were not affected. Limit, unchanged: a client that leaves while its request waits for the person's approval keeps its session until that approval is answered or the session is disconnected, because the bridge cannot tell it from a client that piped its input and is reading the answer. New test: `attached_server_exits_when_its_client_closes_stdin`, which fails without the fix; the A6.2 tests now hold the client's input open, so the app ends those sessions.

2026-12-28 Review of the standard-input fix (11.6.5, 11.6.7, #423) — Independent review by GPT-6.2 Sol of `a75aebb8` found no P1, one P2 and three P3, all fixed. The server returned as soon as it saw the end of input, so it could exit with code 0 although the person had pressed Disconnect, and could drop a notification the app sent before the last answer. It now hangs up at the end of input and handles events until the bridge's closing event, which is always the last. The test's app has a read time limit, and the plan names the commands and the approval limit.

2026-12-28 Re-check of the standard-input fix (11.6.5, #423) — GPT-6.2 Sol re-checked `b3692718`: no P1, one P2 and two P3. Fixed: the test's app now takes only a closed connection as the hang-up, not a bad frame. Not changed, P2: a Disconnect the app sends after the last answer can be lost when the server hangs up, so it exits with code 0. The client has left and has every answer by then, so that is a normal end; 11.6.5 now says so. Not changed, P3: the test of a Disconnect during the last request waits 100 ms for the end of input to be queued first; on a stalled machine it would check the other order, which must give the same result, so it cannot fail wrongly.
