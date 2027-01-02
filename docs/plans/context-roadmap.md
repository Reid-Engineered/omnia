# Circuit context: roadmap for agents

The task list for the Circuit Context Engine. The reference for every `C`-prefixed id used here
(`CB`, `CK`, `CD`, `CINV`, `CTC`, `CQ`, `HC`) is [context-plan.md](context-plan.md). Unprefixed
ids are in the canvas files; `W`, `A`, `U`, `P` and `S` ids are in the wiring, agent, UI, parts
and simulation files; `XD` ids are the cross-plan decisions recorded in context-plan.md
section 6.1.

This roadmap runs beside the others. Milestone C1 touches the new `circuit` lane and one `doc`
task, C1.1, which waits for parts P2.1–P2.3 and C1.9 (XD7); C1.9 gives sim S1.2 its
bindings (XD4); C2 adds to the agent lane after A1.8; C3 waits for the parts plan's
milestone P2.

## How to work a task

The same steps as AGENTS.md: pick a `todo` task whose dependencies are all `done` (a
`needs-human` dependency is not `done`), branch from current `main` as `task/<id>-<slug>`, mark
it `doing`, read what **Read** names, do **Do** inside **Owns**, run the standard checks and
**Done when** checks, set the status, and append one log entry at the end of this file.

C1 and later tasks require a recorded owner disposition at HC1 and C0.2 marked `done`.
C2–C5 also require the completed HC2 reference campaign, a recorded owner disposition
and C1.8 marked `done`. Campaign
preparation and `needs-human` status never satisfy either prerequisite.

Statuses: `todo`, `doing`, `done`, `blocked (reason)`, `needs-human`.

## Rules

AGENTS.md, canvas roadmap rules 1 to 12, wiring roadmap rules 13 to 16 and agent roadmap rules
17 to 19 apply, with branch names `task/<id>-<slug>`, for example `task/C1.2-graph`. Three more:

20. **Derived only.** `omnia-circuit` never edits a document (CD1, CINV1). If a task seems to
    need a mutator, stop and log it.
21. **Every output is proved deterministic.** A task that adds an output adds it to the CINV2
    and CINV3 property tests in the same pull request.
22. **Keep the plans true.** A task that changes a constant, decision or signature updates
    context-plan.md in the same pull request, and any file section 15 lists for it.

## Standard checks

As in AGENTS.md: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`,
`cargo test --workspace`, `cargo deny check`.

## Lanes

| Lane | Owns | Needs GPUI |
| --- | --- | --- |
| `circuit` (new) | `crates/omnia-circuit/`, `context-plan.md`, `context-roadmap.md` | No |
| `doc` | The lineage token in `crates/omnia-doc/src/doc.rs` (C1.9); `Change::net_delta`, `edited_parts`, `modified_wires` and `modified_labels` in `command.rs` and `undo.rs`, and their source in `connectivity.rs` (C1.1). Both after parts P2.1–P2.3, one at a time, C1.9 first (XD7) | No |
| `agent` | The `context` operation in `crates/omnia-agent/` and its MCP mapping in `crates/omnia-cli/` (C2) | No |
| `bench` | `crates/omnia-bench/benches/circuit.rs`, `docs/measurements/C*.md` | No |

## Milestones

| # | Delivers | Gate task | Gated |
| --- | --- | --- | --- |
| C0 | context-plan.md and this roadmap; owner decisions | C0.2 | HC1 |
| C1 | Net delta; `omnia-circuit`: graph, keys, names, bindings for lowering, journal, views, tier 0 findings | C1.8 | CB1 to CB6, CB9, CB10, CINV1 to CINV10, CINV12 to CINV14, HC2 |
| C2 | `context` operation, edit deltas, `omnia_context` over MCP, question set | C2.5 | CB11, CB12, CINV11, HC3 |
| C3 | Electrical semantics: roles, ground, tier 1 and tier 2 findings | C3.3 | CB7, HC4 |
| C4 | Structure recognition: patterns, channels, rails | C4.4 | CB8, HC5 |
| C5 | Snapshots for jobs and app mode; connectivity refinements if measured | — | as each task says |

## Where each task fits

| Circuit task | Waits for (other roadmaps) | Can start |
| --- | --- | --- |
| C0.1, C0.2 | nothing | now |
| C1.1 | parts P2.1–P2.3 and C1.9 `done` (XD7; C1.9 edits `doc.rs` first), then no open task owning `doc.rs`, `command.rs`, `undo.rs`, `io.rs` or `connectivity.rs` (CQ10) | after HC1 and those tasks |
| C1.2 | nothing | after HC1 |
| C1.9 | sim S1.1 (symbol class); parts P2.3 (releases `doc.rs`, XD7); sim S1.2 waits for C1.9 (XD4) | after C1.2, S1.1 and P2.3 |
| C1.3 to C1.7 | nothing beyond C1.1 and C1.9 | after HC1 |
| C2.1, C2.2 | A1.8 | after C1.8 and A1.8 |
| C2.5 | A1.9 (creates the agent contract) | after C2.4 and A1.9 |
| C3.1 | parts P2 (embedded definitions with pin roles in `Doc`) | after C1.8 and P2 |
| C4.1 | C3.1 (role-correct matches need pin roles) | after C3.1 |
| C4.3 | parts P2 (test-only regulator definitions are embedded through it) | after C4.2 |
| C3.3 | A1.9 (the agent contract it extends) | after C3.2 and A1.9 |
| C5.1 | A3.1 or A4.1 | after C1.8, when either needs a snapshot |

## Dependency overview

```
C0.1 -> C0.2 [HC1]
HC1 -> C1.2 (circuit)
C1.2 + sim S1.1 + parts P2.3 -> C1.9 (bindings, lineage token) -> sim S1.2 (lowering, XD4)
C1.9 + parts P2.1-P2.3 -> C1.1 (doc)
C1.1 + C1.9 -> C1.3 -> C1.4 -> C1.5 -> C1.6 -> C1.7 -> C1.8 [HC2]
HC2 + A1.8 -> C2.1 -> C2.2 -> C2.3 -> C2.4;  C2.4 + A1.9 -> C2.5 [HC3]
HC2 + parts P2 -> C3.1 -> C3.2;  C3.2 + A1.9 -> C3.3 [HC4]
C3.1 -> C4.1 -> C4.2 -> C4.3 -> C4.4 [HC5]
HC2 + (A3.1 or A4.1) -> C5.1          HC2 + measured split tails (CQ7) -> C5.2
```

## Human checkpoints

| ID | When | What the owner does |
| --- | --- | --- |
| HC1 | C0.2 | Answers CQ1 to CQ11 or keeps their defaults (CQ9 is already answered by XD4, and CQ2 and CQ10 are bounded by XD5 and XD7); turns CB, CK and CD entries from PROPOSED to DECIDED or amends them, without reopening section 6.1; confirms which open tasks hold `command.rs` and `connectivity.rs` (CQ10). |
| HC2 | C1.8 | Runs the CB1 to CB6, CB9 and CB10 campaign on the reference machine (canvas plan section 2.1). |
| HC3 | C2.5 | Runs the circuit question set through an MCP client and model of their choice, with and without `omnia_context`, and records accuracy, tokens and calls per family; checks which result channel the client forwards. About an hour. |
| HC4 | C3.3 | Runs the CB1 and CB7 campaign on the reference machine with tier 1 and tier 2 findings on. |
| HC5 | C4.4 | Runs the CB1 and CB8 campaign on the reference machine with recognition on. |

---

## Milestone C0: plan and decisions

### C0.1 Circuit context plan and roadmap · done
- Lane: circuit · Depends: none · Read: AGENTS.md; mcp-plan.md sections 9, 10 and 13;
  `parts-plan.md` (PR #85) sections 6 and 10; canvas-plan.md section 10; wiring-plan.md section 10
- Owns: context-plan.md, context-roadmap.md; AGENTS.md (sources of truth); ROADMAP.md (links);
  canvas-roadmap.md (Lanes row `circuit`)
- Do: write both files from the research summary; apply the C0.1 rows of context-plan.md
  section 15; scan for names of other companies and their products (AGENTS rule 1).
- Done when: every `C`-prefixed id is defined once and every reference resolves; no statement
  contradicts a decided `D`, `WD`, `AD`, `UD` or `PD`; the rule-1 scan is logged.

### C0.2 Owner decisions · done → HC1 (signed 2026-11-23, owner-delegated)
- Lane: any · Depends: C0.1 · Read: context-plan.md sections 3, 4, 6 and 14
- Owns: context-plan.md sections 3, 4, 6 and 14; the C0.2 rows of section 15 in the files they
  name
- Do: set this task to `needs-human`. The owner answers CQ1 to CQ11 and reviews the PROPOSED
  entries. Record each answer with its date. Then apply the C0.2 rows of section 15 for the
  decisions kept.
- Done when: every CQ has an answer or a kept default; no entry is PROPOSED; mcp-plan.md and
  canvas-plan.md agree with the decisions kept.

## Milestone C1: the engine

### C1.1 Net delta in `Change` · done
- Lane: doc · Depends: C0.2; parts P2.1, P2.2 and P2.3; C1.9 (which edits `doc.rs` first);
  CQ10 (XD7) · Read: D2, INV10,
  CD2, CINV12, section 6.1 (XD7); parts-plan.md PD8 (change visibility); T2.8 measurements
- Owns: `Change` and `ChangeAcc` in `crates/omnia-doc/src/command.rs`; the `Change` that
  `undo` and `redo` build in `crates/omnia-doc/src/undo.rs`; delta recording in
  `crates/omnia-doc/src/connectivity.rs` and its public re-exports in
  `crates/omnia-doc/src/lib.rs`; `crates/omnia-doc/tests/net_delta.rs`;
  `context-plan.md` section 12 and 15, `canvas-plan.md` section 9, `docs/measurements/C1.1.md`
  and `docs/measurements/C1.1/`.
  Mechanical update only: the `Change` literal in
  `crates/omnia-agent/src/schema/tests.rs` (`section_9_3_example_shapes`).
- Do: add the transaction-level `net_delta` (`retired`, `created`, `mapping`, `moved` for pins,
  wires and labels, `labels`, `renumbered`); add `edited_parts`, `modified_wires` and
  `modified_labels` beside P2.2's `modified`, which keeps PD8's meaning unchanged (CD2). Fix the types in
  context-plan.md section 12 and canvas-plan.md section 9; amend D2 there if `nets_changed`
  needs it. Initialize the new fields in the agent fixture and keep its existing JSON assertion.
- Done when: CINV12 holds over the T5.1 random generator, including batches, undo and
  redo, `SetParam` and `UpdatePartDef`; P2.2's `Change::modified` tests pass unchanged and
  `modified` never lists a part whose only change is designator, value text, position or
  orientation; `edited_parts`, `modified_wires` and `modified_labels` list exactly the items
  whose fields of that kind changed. The agent fixture's JSON assertion passes unchanged.
  The one-way rule `!net_delta.is_empty() ⇒ nets_changed` holds (CD2); the command-boundary
  cases are re-run paired (delta off, delta on) on a development machine and recorded,
  labelled non-certifying, and the reference re-run is requested at HC2.

### C1.2 Crate and circuit graph · done
- Lane: circuit · Depends: C0.2 · Read: CD1, CD7, CK1 to CK4, CINV1, CINV10; section 11.2
- Owns: `crates/omnia-circuit/` (`Cargo.toml`, `clippy.toml`, `src/lib.rs`, `src/graph.rs`,
  `src/keys.rs`, `src/intern.rs`, `tests/graph.rs`, `tests/invariants.rs`); the crate-list line of
  the INV12 test in `xtask/src/main.rs`
- Do: `Circuit::build`: rows, CSR membership, interner, net keys and display names, roles from
  the symbol library (`unspecified` until C3.1).
- Done when: CINV1 and CINV10 pass; keys and names match CK1 and CK2 on CTC-key-01 and
  CTC-name-01 built from scratch; a unit test per key form.

### C1.9 Bindings and ground evidence for lowering · done
Numbered after C1.8 because it was added later (XD4); it lands right after C1.2, before the
journal and the views, so that sim S1.2 can start.
- Lane: circuit, doc · Depends: C1.2; sim S1.1 (symbol class); parts P2.3 (releases `doc.rs`,
  XD7) · Read: section 6.1 (XD4, XD5), CK1, CK3, CK4, CD13, CD18, CINV5, CINV14, section 12
  (`Bindings`, `DocLineage`); sim-plan.md SD7, SK10, SQ3
- Owns: `crates/omnia-circuit/src/bindings.rs`; `crates/omnia-circuit/tests/bindings.rs`; the
  `bindings` module declaration and `pub use bindings::{Bindings, BoundNet, Stale};` re-export in
  `crates/omnia-circuit/src/lib.rs`; the `DocLineage` type, its field, `Doc::lineage()` and
  re-export in `crates/omnia-doc/src/doc.rs` and `crates/omnia-doc/src/lib.rs`, with its unit test
  there; the `Circuit::lineage` field/getter, `omnia_symbols::SymbolClass` wiring and `PinSortKey`
  content/geometry population in `crates/omnia-circuit/src/graph.rs`; the `PinSortKey::cmp_cd18`
  full geometry, parameter-override and embedded-definition tie-breakers in
  `crates/omnia-circuit/src/keys.rs`; CD18 and section 12 signature updates in `context-plan.md`
- Do: add the lineage token (CD18). Add the read-only `Circuit::bindings(&doc)`: refuse when
  the circuit's (lineage, revision) differs from the document's; per net its CK1 key, its
  current `NetId`, member pins as (part, stored pin index), labels and declared ground evidence
  (CK4: `Ground`-class parts, labels `0`); per pin its net; pins, labels and nets in CD18's
  order. Borrowed views only: no allocation per read, no solver node, no SPICE text, no name or
  topology heuristic. Until C1.3, the host rebuilds the circuit whenever the pair moves.
- Done when: CINV14 holds under property test, including shuffled insertion orders; CTC-bind-01
  (with its same-revision divergent forks; with `SetParam` once parts P2.2 is `done`) and
  CTC-bind-02 pass; CTC-gnd-02's `Ground`-part and `0`-label nets pass (its `ground`-role pin
  case waits for C3.1); a `doc.rs` test shows `new`, `load` and `fork` give distinct tokens,
  commands keep the token and `fork() == self` still holds; a compile-fail doctest shows
  `CircuitKey` has no conversion to or from `NetId`, and CINV1 keeps `omnia-agent` (and so
  `NetKey`) out of the crate. The `NodeId` check belongs to sim S1.2 (context-plan.md
  section 15), and C2.1 checks that the `context` DTOs keep CK1 keys and `NetKey` distinct.

### C1.3 Incremental update · done
- Lane: circuit · Depends: C1.1, C1.2, C1.9 · Read: CD5, CD18, CINV2, CINV5, CINV14
- Owns: `crates/omnia-circuit/src/update.rs` (coordinator-widened 2026-11-30: `crates/omnia-circuit/src/graph.rs` for incremental graph mutation hooks, `crates/omnia-circuit/src/intern.rs` for `LookupMap::remove` backshift deletion)
- Do: use the same-lineage revision transition in CD18 to apply `Change` and `net_delta`.
  Recompute only touched nets, backdate unchanged ones and keep bindings and ground evidence
  current (CD5).
- Done when: CINV2 holds over the T5.1 random generator with undo and redo, `SetParam` and
  `UpdatePartDef`; CINV14 holds after incremental updates. In CTC-bind-01, valid successive
  changes advance bindings without rebuilding. Check that a same-revision no-op leaves the
  circuit unchanged, a skipped revision triggers a rebuild, and stale reads fail (CINV5).

### C1.4 Journal and `since` · done
- Lane: circuit · Depends: C1.3 · Read: CD6, CK8, CINV4
- Owns: `crates/omnia-circuit/src/journal.rs`
- Do: signed facts per revision, the ring, checkpoints, consolidation, truncation; key-churn
  counter for CQ1.
- Done when: both CINV4 oracles pass under property test; CTC-key-01, CTC-key-02, CTC-key-06, CTC-key-07 and
  CTC-since-01 to 06 pass, including the base-revision boundaries after open, rebuild and
  eviction.

### C1.5 Views and rendering · done
- Lane: circuit · Depends: C1.4 · Read: section 9; CD8, CD17, CK7, CK9, CK10, CK13 to CK15,
  CINV3, CINV7, CINV9, CINV13
- Owns: `crates/omnia-circuit/src/view/`, `src/render.rs`
- Do: `outline`, `net`, `focus`, `since` (reading `(&Circuit, &Journal)` unless `Journal` is folded into `Circuit` by a task owning `graph.rs`/`update.rs`, including cursor paging for oversized entries under CK8/CTC-since-06), `path`, `check` and the summary, in `lines/1` and
  JSON, with budgets, cursors, continuation, elisions, hub capping, handle resolution and the
  outline cache.
- Done when: CINV3, CINV7, CINV9 and CINV13 hold under property tests; CTC-key-03,
  CTC-order-01, CTC-view-01 to 04, CTC-hub-01, CTC-handle-01 and CTC-inj-01 pass, in both
  formats.

### C1.6 Tier 0 findings · done
- Lane: circuit · Depends: C1.3, C1.5 · Read: CD11, CK5, section 9.4, CINV8
- Owns: `crates/omnia-circuit/src/findings.rs`; the `findings` view
- Do: the tier 0 rows of section 9.4, maintained in `update`.
- Done when: CINV8 holds; CTC-key-04, CTC-key-05, CTC-find-01, CTC-find-03, CTC-find-04 and
  CTC-gnd-01 pass; section 9.4's case folding and blank-designator rules have unit tests; tier 0
  findings and the outline cache are in CINV2.

### C1.7 Benches and allocation proofs · done
- Lane: bench · Depends: C1.6 · Read: CB1 to CB6, CB9, CB10, CINV6; canvas plan section 2.1
- Owns: `crates/omnia-bench/benches/circuit.rs`, `crates/omnia-bench/Cargo.toml` (`circuit` `[[bench]]`, `omnia-circuit` dev-dep, `circuit-mem-probe`), `Cargo.lock`, `crates/omnia-circuit/tests/alloc_circuit.rs`, `docs/measurements/C1.7.md`, and coordinator-authorized `CINV6` warm-path zero-alloc fixes in `crates/omnia-circuit/src/{lib.rs,graph.rs,journal.rs,findings.rs,render.rs,view/*}` (`context-plan.md` §12 synced)
- Do: per-query timing into `hdrhistogram` with varied, seeded targets that include the
  largest net and the densest neighbourhood; whole-sheet outline; `update` timed paired with
  the command-boundary cases; resident memory by the counting allocator (CB10); the
  whole-sheet `Circuit::bindings` read, cold and after an incremental update, recorded for sim
  SB2 and SB3 evidence and gating nothing (XD9).
- Done when: CINV6 passes with negative controls, the specified warm-up and the separately counted oversized journal case; the
  bench runs on a development machine and its numbers are recorded and labelled.

### C1.8 Gate: milestone C1 · done → HC2 (certified 2026-12-08 on Orion; owner-approved amendment)
- Lane: bench · Depends: C1.7 · Read: section 3
- Owns: `docs/measurements/C1.8.md` and `docs/measurements/C1.8/`
- Do: prepare the reference campaign as one command; record development-machine numbers;
  measure split tails on the largest net (CQ7) and key churn (CQ1).
- Done when: the campaign script, order file and case list are fixed and the owner has run and recorded HC2.
  With only the script ready, set `needs-human` and keep downstream tasks gated.

## Milestone C2: agent surface

### C2.1 The `context` operation · done
- Lane: agent · Depends: C1.8, A1.8 · Read: CD9, CK12, CK13, CINV5, CINV11; mcp-plan.md 9
- Owns: `crates/omnia-agent/src/context.rs`; the `context` DTOs in `src/schema/`; its schema
  file and catalog entry; `omnia-circuit` ownership in the service's document entry (extended
  per coordinator guidance to `crates/omnia-agent/src/error.rs` for `CK12`/`CK13`/`CK10` errors,
  and minimal mechanical lockstep in `docs/agent/omnia-agent.md` plus `atc-mcp-01`,
  `jobs-handshake`, `jobs-stateless` `.out.jsonl` transcripts)
- Do: decode, dispatch, render through `omnia-circuit`, enforce budgets; the host updates the
  circuit after every `apply`, `undo` and `redo`.
- Done when: AINV5 and AINV11 cover `context`; CINV11 holds; unknown handles list a bounded
  prefix of the closest names; CTC-view-05 and CTC-handle-02 pass.

### C2.2 Circuit delta on `apply` and `preview` · done
- Lane: agent · Depends: C2.1 · Read: CD14, AD3, AINV2
- Owns: the optional `circuit` request field in `src/schema/request.rs` (`EditArgs`, `ApplyArgs`)
  and the `circuit` result field in `src/schema/response.rs`, with their schema files and the
  `<op>.arguments` schemas; the service's apply and preview paths
- Do: render `since` for the edit into the result when asked; preview computes it on the
  fork; the option stays outside the operations a `preview_id` binds (CD14).
- Done when: CTC-apply-01 and CTC-apply-02 pass: a request without `circuit` gives exactly today's bytes from
  the same starting revision; a no-op gives an empty view; preview and apply with the same
  option give byte-identical `circuit` fields (AINV2); an idempotent replay returns the stored
  bytes and a replay with a different option is `idempotency_conflict` (AINV7).

### C2.3 `omnia_context` over MCP · done
- Lane: agent · Depends: C2.2 · Read: CD10, CQ3; mcp-plan.md 10 and 10.5
- Owns: the `omnia_context` tool mapping and the `omnia://doc/{doc_id}/context` resource in
  `crates/omnia-cli/`; their transcript fixtures
- Do: the tool with one to five worked examples, its `outputSchema`, both result channels as
  CD10 says, in all three AK1 revisions; the resource; measure a stdio round trip on Windows,
  labelled.
- Done when: CTC-mcp-01 passes in every AK1 revision; structured results validate against the
  `outputSchema`; each channel stays within CB11; the tool list order is fixed and tested.

### C2.4 Circuit question set · done
- Lane: circuit · Depends: C2.3 · Read: section 10; CB11, CB12, CQ6
- Owns: `crates/omnia-circuit/tests/questions/`; `docs/measurements/C2.4.md` and `docs/measurements/C2.4/`
- Do: the question families and sheets of section 10, each with a call plan and oracle answer;
  the CI proxy; token counts for the default budget with the tokenizers available.
- Done when: every question passes the proxy within CB11 and CB12; the bytes-per-token ratio is
  recorded.

### C2.5 Gate: milestone C2 · needs-human → HC3
- Lane: agent · Depends: C2.4, A1.9 · Read: CD16; section 10
- Owns: `docs/measurements/C2.5.md`; `docs/agent/omnia-agent.md` (the context section)
- Do: write the HC3 run sheet; add `omnia_context` to the agent contract with evidence tiers.
- Done when: the owner has run HC3 and the results are recorded, or the task is `needs-human`
  with the run sheet ready.

## Milestone C3: electrical semantics

### C3.1 Roles, kinds and ground · done
- Lane: circuit · Depends: C1.8, parts P2 · Read: CK3, CK4, CD13, PD5, PD6, section 6.1 (XD5)
- Owns: role and kind columns in `crates/omnia-circuit/src/graph.rs`; tier 1 in `findings.rs`
- Do: read pin names and roles from embedded definitions (authoritative for roles, XD5); set
  net kinds from roles and declarations (the ground reference stays C1.9's declared evidence,
  CK4); tier 1 rows of section 9.4. A part's effective value is its override, else its
  definition's default (PD6); unmodelled legacy parts keep their free text, and only those can
  raise `value.unparsed`.
- Done when: CTC-find-02 and the whole of CTC-gnd-02 pass; tier 1 findings are in CINV2; pin
  names appear in the line form; CINV14 still holds with roles present.

### C3.2 Tier 2 findings · done
- Lane: circuit · Depends: C3.1 · Read: CD11, CB7
- Owns: `crates/omnia-circuit/src/findings_lazy.rs`; the CB7 cases in
  `crates/omnia-bench/benches/circuit.rs`
- Do: the tier 2 rows of section 9.4, computed lazily and cached per revision.
- Done when: each rule has a positive and a negative fixture; CB7 recorded on a development
  machine.

### C3.3 Gate: milestone C3 · needs-human → HC4
- Lane: bench · Depends: C3.2, A1.9 · Owns: `docs/measurements/C3.3.md` and
  `docs/measurements/C3.3/`; the findings section of `docs/agent/omnia-agent.md`
- Do: prepare the CB1 and CB7 reference campaign as one command; record development-machine
  numbers; list the new findings in the agent contract.
- Done when: the owner has run HC4, or the task is `needs-human` with the script ready.

## Milestone C4: structure recognition

### C4.1 Patterns and matcher · done
- Lane: circuit · Depends: C3.1 · Read: CD12, CK6, CK11, CB8, CINV8
- Owns: `crates/omnia-circuit/src/recognise.rs`, `src/patterns/`; the CB8 cases in
  `crates/omnia-bench/benches/circuit.rs`; added during the task (logged 2026-12-15):
  `crates/omnia-circuit/tests/recognise.rs`, the `OMNIA_CIRCUIT_CASES` group switch in that
  bench's `bench()`, and `docs/measurements/C4.1.md` with `docs/measurements/C4.1/`; one field,
  `Circuit::build_id`, in `crates/omnia-circuit/src/graph.rs` (logged 2026-12-16)
- Do: the anchored, step-capped matcher over role classes with hub exclusion and local
  rematch; patterns: divider, RC and LC filter, pull-up and pull-down, decoupling, op-amp
  inverting, non-inverting and follower.
- Done when: CTC-rec-01 passes; every pattern has positive, negative and symmetric fixtures;
  recognition output is in CINV2 and CINV3.

### C4.2 Channels · done
- Lane: circuit · Depends: C4.1 · Read: CD12
- Owns: `crates/omnia-circuit/src/channels.rs`
- Do: the versioned hash, grouping and confirmation; `same topology` and `identical`.
- Done when: CTC-rec-02 passes; a hash-collision fixture is caught by confirmation.

### C4.3 Rails and power tree · done
- Lane: circuit · Depends: C4.2 · Read: CD13; PD4, PD8
- Owns: `crates/omnia-circuit/src/rails.rs`; test-only regulator definitions in
  `crates/omnia-circuit/tests/fixtures/`, embedded through `PlacePart` as PD8 allows (the
  starter library promises no regulator)
- Do: rails in evidence order; regulator edges; a power graph allowing several sources.
- Done when: fixtures for a single rail, two regulators in series and two sources on one rail.

### C4.4 Gate: milestone C4 · needs-human → HC5
- Lane: bench · Depends: C4.3 · Owns: `docs/measurements/C4.4.md` and `docs/measurements/C4.4/`
- Do: prepare the CB1 and CB8 reference campaign as one command; record development-machine
  numbers and precision and recall on the hand-built circuits.
- Done when: the owner has run HC5, or the task is `needs-human` with the script ready.

## Milestone C5: as needed

### C5.1 Snapshots · done
- Lane: circuit · Depends: C1.8, and A3.1 or A4.1 · Read: section 11.3
- Owns: `crates/omnia-circuit/src/snapshot.rs`, `crates/omnia-circuit/src/lib.rs` (exports),
  `crates/omnia-circuit/src/{graph.rs,update.rs}` (`source_lineage` field), and
  `crates/omnia-circuit/tests/alloc_snapshot.rs`
- Do: chunked copy-on-write publication on first read after a revision change.
- Done when: CINV6 still holds for `apply`; a reader on another thread sees one consistent
  revision.

### C5.2 Connectivity refinements · needs-human (optional)
- Lane: doc · Depends: C1.8 and split tails measured in C1.1 or C1.8 (CQ7)
- Owns: `crates/omnia-doc/src/connectivity.rs` (spanning-forest bit with replacement
  promotion, batched search)
- Done when: INV10 and CINV12 hold, including the two-delete cycle case (context-plan.md
  11.1); the measured tail drops on the case that triggered it.

## Log

Append one entry per finished or blocked task. Newest last.

```
<date> <task id> <status> — what was done; numbers with hardware; deviations from the plan;
                             anything the next task needs to know.
```

2026-11-23 C0.1 done — wrote context-plan.md and context-roadmap.md from a review of
AGENTS.md, ROADMAP.md, mcp-plan.md, the parts plan in PR #85, the T2.8 measurements, and the
omnia-doc, omnia-symbols and omnia-agent sources at 3224084, plus a research summary kept
outside the repository (incremental connectivity, data layout, electrical conventions,
structure recognition, model accuracy on graph and netlist encodings, and MCP tool design).
Built on the parts plan's decided pin roles (PD5) and typed values (PD6) instead of
re-planning them; CQ2 records the roles some checks would need. Applied context-plan.md
section 15's C0.1 rows: AGENTS.md sources of truth and id prefixes, ROADMAP.md link, canvas
roadmap Lanes row `circuit`. Rule-1 scan done: no company named in the plan text; MCP and
SPICE named as open standards; Windows named only as AGENTS.md names machines. Nothing
measured.

2026-11-23 C0.1 review — independent review (different model) requested changes: 5 blockers,
10 important, 1 nit. Fixed in the plan: CK1 anchor chosen by designator, then geometry, then
id, so names do not depend on insertion order, and the circuit key is a type distinct from
AD8's `NetKey`; CD2 net delta made transaction-level (retired, created, mapping, moved pins,
wires and labels, label text) plus a `modified` list, owned with `undo.rs` by C1.1; CD5
invalidation rules for renames and duplicate designators; CD6 `since` defined as a net effect
with events derived at query time, no truncated entries, defined edge responses, merge cost
O(F log k); CK14 and CK15 revision-bound cursors and continuation lines for lossless paging;
CK13 typed handles and `ambiguous_handle` (CINV13); CB1 moved out of `Doc::apply` (about
0.08 ms headroom on the worst certified case); CD10 schema and per-channel byte limits; CD14
opt-in; CK9 tagged, escaped line grammar; roadmap dependencies, ownership, HC4 and HC5.
The review also flagged the commit trailer and PR footer, which name the authoring tool, under
rule 1; the owner confirmed on 2026-11-23 that authoring-tool attribution is an exception.

2026-11-23 C0.1 re-review — second independent review (different model) of b6a69b4 requested
changes: 2 blockers, 10 important, 3 nits. Fixed: CK8 base revision (the first edit after open
is answerable) and single oversized entries kept alone; CD6 journals every label text, and
event rules got a fixed precedence (a lone pin joining a net is a `move`), with CTC-since-04
to 06 and CTC-key-06; CD2 `renumbered` for NetId swaps with unchanged membership, and
`nets_changed` keeps its current value with only the one-way rule proved; CD5 invalidation
derived from what each record reads (CTC-key-05, CTC-find-03 widened); visible order and ties
by content and geometry before ids (CTC-order-01, CINV3 restated); CK10, CK14 and CK15
composite budgets, cursor views, typed handles between views, JSON fragments and a `text`
view (CTC-view-03, CTC-view-04); CK9 grammar per field (CTC-inj-01 widened); CK13 resolution
collects all candidates; CD10 error envelope; CD14 preview_id interaction; C2.2, C3.2, C3.3,
C4.1 and C5.1 ownership and dependencies. Also, at the owner's request, every research claim
now cites a source listed in context-plan.md section 16, with links. Section 16.2 links to
product documentation and user reports as citations only; the owner decides whether that is
acceptable under rule 1.

2026-11-23 C0.1 cross-plan alignment — merged `main` at 9d4b844 (sim plan S0.1, T3.4) into the
branch, keeping both id registrations in AGENTS.md (S and C, plus `HC*` in hard rule 4) and
both plan links in ROADMAP.md. Applied cross-plan decisions XD1–XD9 (coordinator,
owner-delegated, 2026-11-23), recorded with their text in context-plan.md section 6.1. XD4:
new task C1.9 (`Circuit::bindings`: revision-matched pin-to-net bindings and declared ground
evidence, read-only, depends on C1.2 and sim S1.1 only, so sim S1.2 can start before the
journal and views), CINV14, CTC-bind-01 and CTC-gnd-02; CQ9 answered (lowering is `omnia-sim`'s
and consumes C1.9; no parts-plan netlister); CK4 and CD13 ground evidence is sim SQ3's default
(`Ground`-class part or label `0`; `GND` alone gets `ground.name_only`), and name or topology
heuristics never reach the bindings; CK1 keys, `NetKey` and `NodeId` stay distinct. XD5: CK3
separates pin roles from sim S1.1's symbol class; CQ2 keeps its default. XD6: section 9.4 ERC
crosswalk (ERC001–ERC008 to finding ids), case folding and blank designators defined once,
new tier 0 `designator.blank`, `ground.missing` moved to tier 0 (it needs symbol class, not
roles), CTC-find-04; context severities advisory, sim's policy is the Run gate. XD7: C1.1 waits
for parts P2.1–P2.3 and sim S1.1 (CQ10); P2.2's `Change::modified` is widened by C1.1 and joined
by `modified_wires` and `modified_labels`; `SetParam` and `UpdatePartDef` reach invalidation,
the journal (`PartParam`, `PartDef` facts; `param` and `def` events) and `since`. XD8: crate
roles and one-way dependencies in section 5; `set_param` and `update_part_def` take CD14's
`circuit` option; context views never emit floats. XD9: section 16 citation ids renamed
`Ref1`–`Ref33` everywhere they are cited; no budget threshold changed, and C1.7 records the
bindings read for sim SB2 and SB3 evidence. C0.2 (HC1) stays `todo`. Sim-side amendments are
listed in section 15 for sim task S0.2; sim-plan.md and sim-roadmap.md not edited. Rule-1
scan: no company or product newly named in body text; section 16 unchanged except the ids.
Nothing measured.


2026-11-23 C0.1 review follow-up — specified journal endpoint reconstruction and the event
oracle (CD6, CINV4, CB4); bounded candidate errors and escaped fragments (CK10, CK13–CK15,
CD10); defined frozen edit continuations across preview, apply and replay (CD14); made the
CK8 oversized path separately measurable under CINV6; and made HC1 and HC2 runnable-task
prerequisites. Checked cross-plan decisions XD1–XD9 (coordinator, owner-delegated, 2026-11-23),
including the §16 Ref1–Ref33 namespace, and shortened product-source labels to feature
descriptions. No thresholds changed. Nothing measured.

2026-11-23 C0.1 cross-plan alignment, review fixes — independent review of 6a50b28 requested
changes (4 blocking, 2 nits). New CD18: `Circuit::bindings` is bound to one exact document
state by a per-`Doc` lineage token plus revision (a token, not a content fingerprint: O(1),
exact, and nothing added to `Doc::apply`'s 0.08 ms headroom); C1.9 owns the token in
`omnia-doc/src/doc.rs`, so C1.1 now also waits for C1.9; CINV14 and CTC-bind-01 gain a
same-revision divergent-fork case. C1.9 checks only `CircuitKey` against `NetId` and, through
CINV1, `NetKey`; the `NodeId` check is requested from sim S1.2 in section 15. Pin order gets a
geometry tie-break before ids, and label-only and wire-only nets get a defined order (CD18,
CTC-bind-02; the `net` view's member order follows). Coordinator decision: parts PD8's
`Change::modified` keeps its meaning (`def` or `params` changed); C1.1 adds `edited_parts`,
`modified_wires` and `modified_labels`, and CD5 says which list marks which record. Nits: the
ERC003 crosswalk row states the partial overlap (a parseable legacy value still fails sim
preflight for lack of a model binding); the five-name `ground.name_only` list is recorded as
broader than XD4's `GND` case and advisory only. PR #100 body updated. Nothing measured.

2026-11-23 C0.1 cross-plan alignment, sim #104 follow-up — the parts plan (`66f9e49`) now
records the XD7 order as parts P2.1–P2.3, then context, because sim S1.1 no longer owns any
`omnia-doc` file (sim S0.2, PR #104). Removed C1.1's gate on S1.1 (CQ10, C1.1 Depends, Lanes,
where-each-task-fits, dependency overview, section 13). C1.9 keeps S1.1 for symbol class and
now also waits for parts P2.3 before adding the lineage token to `doc.rs`; section 15 asks the
parts plan to show C1.9 before C1.1 in its order line. Section 9.4's crosswalk gains ERC009
(no simulation model) and ERC010 (conflicting rail voltage) as sim-only rows, and the ERC001
row names `ground.missing`'s non-`Ground`-part condition, which sim ERC001 now uses.

2026-11-23 C0.1 review fixes — merged `main` at 0507b1c and checked the edits against
cross-plan decisions XD1–XD9 (coordinator, owner-delegated, 2026-11-23). C1.1 owns the
mechanical agent `Change` fixture update and preserves its JSON assertion. CD2 and CINV12
specify each edit list, including the
position-only case. CK1 and CD18 compare both wire endpoints and compare symbol, value,
orientation and bounds for coincident same-number pins before using ids. CTC-bind-02 covers
both cases under reversed insertion. CD18 and C1.3 distinguish exact-state reads from
next-revision updates. Section 15 assigns the lineage and revision check at lowering entry
to sim S1.2. The ERC003 crosswalk names the shared PK4 parse predicate and refers missing
models to ERC009. CD11 includes ERC009 and ERC010 in the Run gate. Rule-1 scan found no
company or product names introduced in body text. Nothing measured.

2026-11-23 C0.1 rule-1 fix — independent re-review (different model) of `eee05c4` requested
changes on one blocker: section 16.2 retained product-identifying URLs for Ref22–Ref33 and
deferred the hard-rule-1 decision to HC1. Fixed by stripping every product-identifying
destination from Ref22–Ref33 (cited by feature description only, Ref32–Ref33 marked
*(user report)*) and removing the HC1 deferral; HC1 carries no rule-1 disposition for
section 16.2. Nits: CD14 spells out AK5 as 256 entries; the plan header now cites `main`
at `c6b6f2e`. Rule-1 scan of the diff: no company or product name added. Nothing measured.

2026-11-23 C0.2 done (HC1). The owner delegated every pending sign-off to the coordinating agent on
2026-11-23. Section 14 gains an Answer column: CQ1–CQ8 and CQ11 keep their defaults, CQ9 stays
answered by XD4, and CQ10 keeps its default and names the tasks still holding the `omnia-doc`
files (W2.2 `blocked` on WB3; the open tool halves of W3.4 and W3.5; W3.6 holds none of them). Every CB, CK and CD entry is
DECIDED as written; section 6.1 is not reopened. Section 15's C0.2 rows are applied to
mcp-plan.md (9.2 `context` operation and the optional `circuit` field, 9.3, 9.4 CK12 codes,
10.1 `omnia_context`, 10.2 the context resource, 13 the safe loop) and canvas-plan.md section 10;
the `Change` row moves to C1.1, which fixes the shape; parts' XD7 line was already applied in
PR #85. C1 tasks may start once their dependencies are done. Documentation only; rule-1 scan
clean.

2026-11-23 C0.2 review fixes. An independent review found CQ10 wrongly listed W3.6 (it owns
`follow.rs` and `tool/label.rs`, none of the five guarded files) and that mcp-plan.md 9.2 gave
the `circuit` field to C2.1 (C2.2 owns it). Both fixed; mcp-plan.md 10.1 also lists `circuit?`
on `omnia_preview` and `omnia_apply` and states the CD10 exception precisely.

2026-11-25 C1.2 done — added GPUI-free crate `crates/omnia-circuit/` (`Cargo.toml`, `clippy.toml`,
`src/lib.rs`, `src/intern.rs`, `src/keys.rs`, `src/graph.rs`, `tests/graph.rs`,
`tests/invariants.rs`) and added `omnia-circuit` to the INV12 crate list in `xtask/src/main.rs`.
Implemented `Circuit::build` over `Doc`'s public read-only API (CD1, CINV1): dense SoA rows for
parts, pins and nets, CSR slices for net member pins (both `PinRow` and `(PartId, u32)` in CD18
pin order, ready for C1.9), member labels (CD18 label order), candidate names and declared ground
evidence (CK4), contiguous-buffer string interner (`StrId` intentionally non-`Ord`, CD7), CK1
`CircuitKey` (distinct from `NetId`/`NetKey`/`NodeId`), CK2 display names and candidates, CK3
`PinRole` (`Unspecified` until C3.1) and `SymbolClass` (`Ground-COM-General` -> `Ground`, else
`Component` until sim S1.1), CK4 ground evidence/kinds, and CK7 hub flags. `clippy.toml` disallows
`HashMap`/`HashSet` iteration methods and iterator types (CINV10). Tests verify CINV1, CINV10
(including insertion-order independence), CTC-key-01 and CTC-name-01 built from scratch, every CK1
key form, CD18 tie-breakers, CK3/CK4/CK7, and `cmp_natural` total-order proptests. Minor API
note: `Circuit::net_of_pin` returns `Option<NetRef>` instead of panicking on unknown ids.
Nothing measured; rule-1 scan clean.

2026-11-25 C1.2 review fixes — addressed all PR #128 independent review findings: replaced
internal `FxHashMap` fields with a non-iterable `LookupMap` (`rustc_hash::FxHasher`, no
`IntoIterator` or iterator methods; probes before growing so hits never rehash), disallowed
`std::collections::{HashMap, HashSet}` and `rustc_hash::{FxHashMap, FxHashSet}` in `clippy.toml`
(closing generic `IntoIterator` and `std::iter::zip` bypasses for both std and alias types while
keeping `.into_iter()` available for `Vec`/`BTreeMap`/`BTreeSet`) and denied
`clippy::iter_over_hash_type`, `disallowed_methods`, and `disallowed_types` in `Cargo.toml`,
verified by positive and negative `clippy-driver` controls (including `FxHashMap`/`FxHashSet`)
asserting exact lint diagnostics under Cargo's lint flags (CINV10);
quoted all section 9.2 record tags in CK9 compound-field components; fixed `cmp_pin_number` so two
unnumbered pins tie at the pin-number step before geometry and stored index (CD18, CK13); replaced
eager `then_some` addition in `Circuit::pin_row` with lazy `then` to prevent `u32::MAX` overflow
panics; updated `context-plan.md` CD7 (CD18 pin order in CSR) and section 12 (`net_of_pin ->
Option<NetRef>`); expanded `tests/invariants.rs` to randomized insertion permutations with
explicit id remapping (including `N(wire:<id>)` display names and equal-pin-number duplicate
designators at distinct positions, CINV3, CINV10); listed `tests/graph.rs` and
`tests/invariants.rs` in C1.2's **Owns**. Nothing measured; rule-1 scan clean.

2026-11-29 C1.9 done — added `DocLineage` (`u64` from process-wide atomic counter) and
`Doc::lineage()` in `crates/omnia-doc/src/doc.rs` (re-exported in `lib.rs`, hand-written `Default`,
fresh per `new`/`Default`/`from_items`/`load`/`fork`, preserved across `apply`/`undo`/`redo`, never
saved, excluded from `PartialEq` so `fork() == self` still holds, CD18). Wired `Circuit::lineage()`
and `omnia_symbols::SymbolClass` (replacing C1.2's pre-S1.1 placeholder enum and name stub in
`crates/omnia-circuit/src/graph.rs`, XD5) so `SymbolClass::Ground` and `SymbolClass::PowerRail`
come directly from `SymbolLibrary`. Added `crates/omnia-circuit/src/bindings.rs` (`Circuit::bindings`,
`Bindings<'a>`, `BoundNet<'a>`, `Stale`): refuses `(lineage, revision)` mismatches including
equal-revision divergent forks, borrows directly from `Circuit` with zero heap allocations per read,
exposes `CK1` key, current `NetId`, CD18-ordered pins `(PartId, u32)` and labels, and declared
`CK4` ground evidence (`Ground`-class parts and `"0"` labels only, no name or topology heuristics,
CD13, XD4, SK10, SQ3). Updated `context-plan.md` section 12 to match the final `Bindings`
signatures (`Bindings::net_of_pin -> Option<BoundNet<'a>>`, `Circuit::lineage`, `net_count`,
`net_by_doc_id`, `net_by_key`, `BoundNet::is_ground_reference`). Added `crates/omnia-circuit/tests/bindings.rs`
covering CINV14 property tests (including shuffled insertion orders and independent connectivity,
ground and CD18 oracles), CTC-bind-01 (with non-primary `SetParam`, wire delete, undo and
same-revision divergent forks), CTC-bind-02 (all CD18 tie-breaks and net groups under reversed
insertion), CTC-gnd-02 (`Ground`-part and `"0"`-label nets vs non-reference heuristics and power
rails; `ground`-role pin `NetKind::Ground (Declared)` waits for C3.1), zero-allocation read proof
with negative control, `doc.rs` lineage unit test, four `compile_fail,E0277` doctests proving
`CircuitKey` has no conversion to or from `NetId`, and CINV1 dependency check. Sim S1.2 can now
consume `Circuit::bindings` and `Doc::lineage`; C1.1 is unblocked on `doc.rs` (XD7). Nothing
measured; rule-1 scan clean.

2026-11-29 C1.9 review fixes — addressed pass-1 (`f3de32c7`) and pass-2 (`383d078f`) independent
review findings: extended CD18 (`context-plan.md`) and `PinSortKey::cmp_cd18`
(`crates/omnia-circuit/src/keys.rs`, populated in `crates/omnia-circuit/src/graph.rs`) to compare
each part's full stored world pin geometry (in stored pin index order, lexicographical by `(x, y)`),
part world origin `(x, y)`, parameter overrides (`Params`), and embedded part definition
(`EmbeddedPartDef` in canonical field order) after body bounds and before `PartId`, all without
allocating, preventing reversed insertion of coincident unmodelled or modelled parts from flipping
CK1 anchors or member order; updated the independent CD18 oracle and CINV3 canonicalizer and added
reversed-insertion regressions (`Doc::from_items` unmodelled pin/origin cases plus modelled `tc1`
and `EmbeddedPartDef` cases) in `crates/omnia-circuit/tests/bindings.rs`; expanded `C1.9`'s
**Owns** line to list the `omnia-circuit/src/lib.rs` re-export, `graph.rs`, `keys.rs`,
`omnia-doc/src/lib.rs`, and `context-plan.md` hunks explicitly. Nothing measured; rule-1 scan clean.

2026-11-29 C1.1 done — added transaction-level `NetDelta` (`retired`, `created`, `mapping`,
`moved`, `labels`, `renumbered`, with `NetMember`, `MovedMember`, `NetMapping`, `NetRenumber`,
and `NetDelta::is_empty`, re-exported from `omnia-doc`) and surviving-item edit lists
(`edited_parts`, `modified_wires`, `modified_labels` beside P2.2's `modified`, keeping PD8's
meaning unchanged) to `Change` and `ChangeAcc` in `crates/omnia-doc/src/command.rs`, `undo.rs`,
and `connectivity.rs` (CD2, CINV12, XD7). `Connectivity` maintains `Comp::pin_count`,
`Comp::label_total`, and `Net::member_count` (verified in `assert_invariants`), plus a
generation-stamped `DeltaRecorder` (whose `Clone` returns empty so `Doc::fork` copies zero
scratch state) using O(1) member-count conservation to classify unchanged, renumbered, staying,
retired, and created nets without scanning untouched members. `ChangeAcc` snapshots touched
pre-existing items lazily (cloning `Params` only when mutated/removed, spilling to hash indexes
at >= 16 items) so batches, `Transform` undo/redo, `ReplaceWires`, `SetParam`, `UpdatePartDef`,
and self-cancelling edits report exact surviving changes. Updated `crates/omnia-agent/src/schema/tests.rs`
(`section_9_3_example_shapes`, JSON assertion unchanged), fixed the types in `context-plan.md`
§12 (and §15 status) and `canvas-plan.md` §9 (`nets_changed` keeps D2 meaning with
`!net_delta.is_empty() => nets_changed`), and added `crates/omnia-doc/tests/net_delta.rs`
proving CINV12 over a T5.1-style random generator (apply, undo, redo, batches, `SetParam`,
`UpdatePartDef`, `Transform`, `DragSegment`, `Paste`, `Delete { with_wires }`) plus targeted
unit tests. Note for C1.3: a refused `Batch` that rolls back mid-transaction can renumber a
`NetId` via `free_nets` while keeping `revision` unchanged (partition stays isomorphic under
INV10). Paired (delta off `cb27408` vs delta on) command-boundary run on Windows development
machine (`x86_64`, 16C/24T, Windows 11 Home 26200, AC, Silent scheme; non-certifying, 10
interleaved rotating reps × 1,000 obs/case, recorded in `docs/measurements/C1.1.md`):
`doc_10k_wire_add` p50 +0.0003 ms (p99 0.0035 -> 0.0039 ms), `doc_10k_wire_delete` p50
+0.0004 ms (p99 0.0009 -> 0.0016 ms), `doc_10k_move_100` p50 +0.0483 ms (p99 5.5534 ->
4.6178 ms), `doc_10k_move_100_connected` p50 +0.1119 ms (p99 8.7328 -> 7.6790 ms),
`doc_chain_20k_add` p50 +0.1144 ms (p99 0.1630 -> 0.3695 ms), `doc_chain_20k_delete` p50
+0.0432 ms (p99 0.5338 -> 0.5124 ms), `doc_label_bridge_add` p50 +0.1946 ms (p99 0.0561 ->
0.3488 ms), `doc_label_bridge_delete` p50 +0.1947 ms (p99 0.2343 -> 0.5454 ms). Orion reference
re-run requested at HC2. Rule-1 scan clean.

2026-11-30 C1.3 prerequisite — Changes carry the emitting document lineage (CD18, CINV5).
Refused batches restore the original net handles and free-slot order before returning
(CINV12), resolving the rollback issue recorded in C1.1.

2026-11-30 C1.3 done — implemented `Circuit::update` in `crates/omnia-circuit/src/update.rs`
using CD18's same-lineage next-revision transition and CD5's invalidation and backdating rules:
checks `change.lineage == doc_lineage` before taking either the `NoOp` or `Incremental` path;
same-revision validated no-ops (`dirty: None`) on the matching lineage leave `Circuit` unchanged
(`UpdateOutcome::NoOp`); skipped revisions, lineage mismatches (on either `self.lineage` or
`change.lineage`), and stale `Change` records fall back to `Circuit::build`
(`UpdateOutcome::Rebuilt`); same-lineage next revisions apply `Change::removed`, `net_delta`
(`retired`, `renumbered`, `created`, `moved`, `mapping`, `labels`), `Change::added`, and
surviving-item edits (`edited_parts`, `modified`, `modified_labels`, `modified_wires`),
recomputing only touched nets via shared `compute_net_derived` / `PinKeyCols` /
`cmp_cd18_net_repr` helpers, backdating `net_changed_at` on unchanged nets, and maintaining CD18
net ordering, `key_to_net`, `name_to_nets`, and `Circuit::bindings` ground evidence. Within
coordinator-widened `Owns` (plus `lib.rs` `pub mod update;` per AGENTS.md):
`crates/omnia-circuit/src/intern.rs` adds `LookupMap::get_mut`, backward-shift
`LookupMap::remove` (including wrapped probe-chain deletion coverage), and `StrId::PLACEHOLDER`;
`crates/omnia-circuit/src/graph.rs` exposes `pub(crate)` columns, `FreeRanges` CSR/pin free
lists, `UpdateScratch`, live ordered row tracking `part_rows_ordered`/`net_rows_ordered`,
`label_id_to_net`, `part_bodies`, and shared net-derivation helpers. Tests in `update.rs` verify
CINV2 and CINV14 over the T5.1 random command generator (undo, redo, `SetParam`, `UpdatePartDef`,
`SetText`, duplicate designators, `Transform`, `DragSegment`, `Paste`, `Delete`, `Batch` including
refused `Batch` rollbacks without rebuilding), CINV14 insertion-order independence after
incremental updates, `CTC-bind-01` advancing without rebuilding, `CTC-key-04`, `CTC-key-05`, CD5
backdating, same-revision no-op, skipped-revision rebuild, lineage-mismatch rebuild (including
equal-revision cross-fork incremental and no-op `Change`s), refused `Batch` followed by no-op and
edit, and CINV5 stale-read refusal. Nothing measured; rule-1 scan clean.

2026-11-30 C1.4 done — implemented standalone `Journal` alongside `Circuit` (`open`,
`with_limits`, `reset`, `update`, `record`, `since`, `since_checked`, `since_with`, `interval`,
`interval_with`, `consolidate_facts`, `snapshot_facts`, `churn`, owned `Since`, `SinceView`,
`SinceScratch`), signed facts (`SignedFact`, `Fact`), bounded preallocated ring storage (CK8:
1,024 revision slots, 262,144 fact slots, and dedicated oversized single-entry buffer),
checkpoint reconstruction for historical endpoints, k-way merge consolidation, truncation
(`Since::Truncated`), and CQ1 key-churn counters (`KeyChurn`: `revisions_recorded`,
`total_facts_recorded`, `unlabelled_net_rekeys`, `unlabelled_pin_fact_churn`,
`labelled_net_rekeys`, `wire_net_rekeys`, `evicted_entries`, `oversized_entries`) in
`crates/omnia-circuit/src/journal.rs` (plus `pub mod journal;` re-exports in
`crates/omnia-circuit/src/lib.rs` per AGENTS.md). Updated `context-plan.md` §11.2 and §12 to
document the standalone `Journal` API and noted the `C1.5` handoff: `C1.5` reads `(&Circuit,
&Journal)` and owns cursor paging over `since` including oversized `CK8` / `CTC-since-06`
entries (or a downstream owner of `graph.rs`/`update.rs` may fold `Journal` into `Circuit`).
`SinceScratch` reuses retained `Vec` storage; `BinaryHeap`, `BTreeMap`/`BTreeSet`
reconstruction maps, and `classify_events` working buffers still allocate and remain logged for
`C1.7`'s `CINV6` allocation proof pass. `Journal::open`, `Journal::update`, and
`Journal::record` track base-revision boundaries cleanly across open, skipped-revision and
lineage-mismatch rebuilds, and ring evictions, relying on the CQ1 default (derived CK1 anchor
keys with key-churn counters, no persisted net keys). `omnia-circuit` tests (`36` unit + `8`
bindings + `10` graph + `3` invariants + `4` doctests, covering both CINV4 property-test oracles
with and without evictions against an independent snapshot classifier, CINV5 stale-read checks,
CQ1 counters, `CTC-key-01`, `CTC-key-02`, `CTC-key-06`, `CTC-key-07`, and `CTC-since-01`..`06`),
`cargo fmt --all --check`, `cargo clippy -p omnia-circuit --all-targets -- -D warnings`, `cargo
deny check`, `python -m unittest discover -s .github/wiki`, and `git diff --check` pass on Windows
(certifies no budgets; full `--workspace` and `omnia-bench` checks left to CI); rule-1 scan clean.

2026-12-01 C1.5 done — implemented budgeted circuit views, cursors, handle resolution,
`OutlineCache`, `lines/1` and JSON rendering, and strict `CK9` escaping/parser in
`crates/omnia-circuit/src/view/` (`mod.rs`, `handle.rs`, `cursor.rs`, `text.rs`,
`findings.rs`, `outline.rs`, `net.rs`, `focus.rs`, `path.rs`, `check.rs`, `since.rs`,
`summary.rs`) and `crates/omnia-circuit/src/render.rs` (plus `crates/omnia-circuit/Cargo.toml`
for workspace `serde`/`serde_json`, `pub mod view; pub mod render;` and re-exports in
`crates/omnia-circuit/src/lib.rs`, and `crates/omnia-circuit/tests/views.rs`). Implemented all
views (`summary`, `outline`, `net`, `focus`, `since` over `(&Circuit, &Journal)` including
oversized `CK8` / `CTC-since-06` cursor paging, `findings` tier/handle filter hook for C1.6,
`path`, `check`, and `text`) with `CK10`/`CK15` budget sharing, unused-share carry-forward,
4,096–32,768 clamping, 2,048 minimum view share elision, intact record-boundary pagination plus
single-record `P`/`+` and `key`/`part`/`of` splitting, `>1,024`-byte / expanded-escape
`<=256`-byte UTF-8 boundary previews + `text` paging, `CK7` hub capping, `CK13`/`CINV13`
bounded sorted prefix errors, `CD18`/`CK14` `(lineage, revision)`-checked `<=64`-char
cursors (`StaleCursor`/`InvalidCursor`), `CINV5` freshness enforcement (`ViewContext::check_fresh`),
and `CD7`/`CB6`/`CD5` `OutlineCache`. Added `serde` and `serde_json` (both MIT OR Apache-2.0,
already in `Cargo.lock` and §13) to `crates/omnia-circuit/Cargo.toml` and synced §12 and §13 in
`context-plan.md`. Review fixes: removed all `#[allow]` attributes (introducing `RenderArgs` and
shared partitioning helpers), completed sub-item splitting (`+` continuations and `part`/`of` JSON
fragments with `sub_pos`/`step_pos`/`item_pos` cursors) across `focus`, `since`, `findings`,
`path`, `check`, and `summary`, replaced raw `NetRow` ordering/cursor fields with `CD18`-rank
indices (`CursorEntity::NetRank`, `cd18_net_ranks`), fixed `path` §9.1 3-pass tie-breaking and
deduplication on rank-sorted slices, eliminated every `fit_document_string(..., None, ...)` call in
`render.rs` (resolving real `LabelText` targets for net aliases, never truncating finding IDs/handles
in `findings` or `since` under either `Unlimited` or bounded budgets via UTF-8 `+id`/`+part` and
`id_part`/`handle_part` fragment pagination), changed `fit_document_string` to require a live
`TextTarget` (eliminating the `None` 256-byte drop branch at compile time) and added lossless
`+part(k/m)` / `*_part`/`*_of` UTF-8 splitting & cursor pagination across all historical, removed,
param, and non-live endpoint fields in `since`, documented `ViewError::to_bounded_error_json`'s
zero-candidate envelope floor in §12 and the non-live splitting tags/fields + alias pagination
in `CK15`, added `alias_pos` pagination & fragment slicing for net aliases in `net` (`lines/1` `A`/`M`
cursors and JSON `part`/`of`), removed `aliases` from `focus` JSON (`FocusRowJson::Net`) and
aligned `focus` `sub_pos` cursor indexing (`0` = step start, `k >= 1` = member `k - 1`) across
`lines/1` and JSON for format parity (`N` + `M` only), restored full `160..=1024` + `4096..=32768`
`CINV13` checks, and hardened tests (`CINV2` recycled `NetRow` slot regression & all-9-view
rebuild/shuffled property tests, unconditional `CINV13`, `<=64`-char ASCII cursor check across
all views, §9.1 `path` tie-break test, long finding ID/handle, 40-label/39-alias `net` & `focus`
format parity + cross-format `focus` cursor resumption (`focus_lines_and_json_format_parity_and_cross_format_cursors`),
and long multibyte `since` historical/param/endpoint `Unlimited` vs `Bytes(4096)` reconstruction
tests via `Circuit::render`, and overflow/pagination reproducers across all views in both formats).
Verified `cargo test -p omnia-circuit` (`37` unit + `8` bindings + `10` graph + `3` invariants +
`25` views covering `CINV2`/`CINV3`/`CINV7`/`CINV9`/`CINV13`, `CTC-key-03`, `CTC-order-01`,
`CTC-view-01`..`05`, `CTC-hub-01`, `CTC-handle-01`..`02`, `CTC-inj-01`, `CTC-since-06`, §9.1,
long finding/`since`/alias lossless splitting, `focus` format parity & cross-format cursors, and
overflow pagination + `4` doctests), `cargo fmt --all --check`, `cargo deny check`,
`cargo clippy` across all 11 non-GPUI crates (`omnia-circuit`, `omnia-doc`, `omnia-symbols`,
`omnia-parts`, `omnia-agent`, `omnia-cli`, `omnia-sim`, `omnia-sim-risc`, `omnia-theme`,
`omnia-plugin`, `xtask`) `--all-targets -- -D warnings`,
`python3 -m unittest discover -s .github/wiki` (`35` tests), and `git diff --check` on macOS (arm64)
(the platform shader compiler is unavailable locally, so `omnia-canvas`, `omnia-app`,
`omnia-bench`, and workspace GPUI crates are left to CI; certifies no budgets); rule-1 scan clean.

2026-12-01 C1.6 done — implemented all 11 Tier 0 findings of §9.4 (`pin.unconnected`,
`net.single_pin`, `label.dangling`, `net.no_pins`, `names.multiple`, `names.case`,
`designator.duplicate`, `designator.blank`, `value.unparsed`, `ground.name_only`, and
`ground.missing`) in `crates/omnia-circuit/src/findings.rs` and wired `Circuit::tier0_findings`,
`Circuit::finding_tier_counts`, `Circuit::findings(Tier)`, `Tier`, and `Findings` across
`crates/omnia-circuit/src/lib.rs`, `crates/omnia-circuit/src/graph.rs`,
`crates/omnia-circuit/src/update.rs`, `crates/omnia-circuit/src/view/mod.rs`,
`crates/omnia-circuit/src/view/findings.rs`, and `crates/omnia-circuit/src/render.rs`, with
sync of §9.1 and §12 in `context-plan.md` and tests in `crates/omnia-circuit/tests/findings.rs`
and `crates/omnia-circuit/tests/views.rs`. Preserved `CINV2` and `CINV3` determinism in both
`lines/1` and JSON by sorting active findings by `(severity, rule_id, canonical CD18/outline
handles)`, clearing all dirty groups in `tier0_reconcile` steps 3 (`designator.duplicate`) and
4 (`names.case`) before re-inserting any rebuilt group so `partition_point` never reads stale
keys across multi-item edits/deletions, matching `omnia-sim` `ERC003` identically on
empty/whitespace legacy unmodelled values (`XD6`), and updating `collect_filtered_findings`
(`pre_sorted: bool` in `view/findings.rs`), `ViewContext::new` (`view/mod.rs`), and
`render_since_standalone_inner` / `render_findings_view` (`render.rs`) to use live
`circuit.tier0_findings()`. Fixed an existing `OutlineCache::update` `CINV2` duplicate-`PartRow`
bug on same-batch delete+add slot reuse (`self.ordered_parts.dedup()` in
`crates/omnia-circuit/src/view/outline.rs`) surfaced by the C1.6 slot-reuse view tests.
Follow-ups logged for owning tasks (`AGENTS.md`): (1) emitting `Fact::Finding` journal events
is left for `C1.4` / `journal.rs` under `CD6` (`C1.6` keeps `journal.rs` untouched since C1.4
`since` scenario tests `ctc_key_01`, `ctc_since_01`, `ctc_since_04`, `ctc_since_05` assert
single-event outputs across Tier 0 transitions); (2) sharing `legacy_numeric_units` between
`omnia-circuit` and `omnia-sim` is logged for future shared cleanup so neither crate duplicates
the `ERC003` table. Implemented `CD11`, `CK4`, `CK5`, `CK6`, `XD2`, `XD4`, `XD6`, `CINV2`,
`CINV3`, and `CINV8`; verified `cargo test -p omnia-circuit` (`37` unit including
`assert_circuit_eq_rebuild` on `tier0_findings`/`finding_tier_counts` + `8` bindings + `12`
findings covering `CINV8` oracle proptest with `Move`/`Reorient`/`SetParam`/`UpdatePartDef`/
`DeleteMulti`, multi-delete `names.case`/`designator.duplicate` reproducers, exact `CTC-key-04`,
`CTC-key-05`, `CTC-name-01`, `CTC-find-01`, `CTC-find-03`, `CTC-find-04`, `CTC-gnd-01`, §9.4
ASCII case-folding/blank-designator/ground/`value.unparsed`=`ERC003` edges, slot-reuse
deletions, and `CINV2`/`CINV3` views + `10` graph + `3` invariants + `25` views updated to
verify live `tier0_findings` pagination and `CINV2`/`CINV3` in both formats + `4` doctests),
`cargo fmt --all --check`, `cargo deny check`, `cargo clippy` across all 11 non-GPUI crates
(`omnia-circuit`, `omnia-doc`, `omnia-symbols`, `omnia-parts`, `omnia-agent`, `omnia-cli`,
`omnia-sim`, `omnia-sim-risc`, `omnia-theme`, `omnia-plugin`, `xtask`) `--all-targets -- -D
warnings`, `python3 -m unittest discover -s .github/wiki` (`35` tests), and `git diff --check`
on macOS (arm64) (the platform shader compiler is unavailable locally, so `omnia-canvas`,
`omnia-app`, `omnia-bench`, and workspace GPUI crates are left to CI; certifies no budgets);
rule-1 scan and zero `#[allow]`/`#[expect]` scan clean.

2026-12-01 C1.7 done — implemented `CINV6`/`CB9`/`CK8` allocation proofs in
`crates/omnia-circuit/tests/alloc_circuit.rs` and `CB1`–`CB6`/`CB10`/`XD9` benchmarks in
`crates/omnia-bench/benches/circuit.rs` (plus `[[bench]]` entry, `omnia-circuit` dev-dep, and
`circuit-mem-probe` feature in `crates/omnia-bench/Cargo.toml`), recorded Apple M1 Max dev-machine
results in `docs/measurements/C1.7.md`, and synced `context-plan.md` §12 (`SinceRequest`,
`RenderScratch`, `ViewContext::with_scratch`, `Circuit::render_since_with`, `SinceScratch`). Under
coordinator-authorized `CINV6` scope, fixed warm-path heap allocations across
`crates/omnia-circuit/src/{lib.rs,graph.rs,journal.rs,findings.rs,render.rs,view/*}` (`Cargo.lock`
updated for dev-dep; pre-sized scratch/free-range coalescing, label-slot preference, Tier-0
`value_unparsed_cache` + best-fit/sized pools, scratch-backed view/render/since paths across all
views and both `Lines`/`Json` pagination probes, and focus frontier slice reuse without
ping-pong, `OutlineCache::compact_arena` `part_caps.fill(None)` with unit regression test
`outline_cache_compact_arena_clears_freed_part_caps_before_slot_reuse`). All 3 `alloc_circuit`
proofs pass in both debug (`44.16s` in full suite) and `--release` (`4.15s`) with negative controls
(`> 0` allocs), zero warm allocations/reallocs (`alloc == 0 && realloc == 0`) across
queries/views/`bindings`/edits (including real `doc.undo()`, real `names.case` `"SIG"`/`"bus"`
collision against `"BUS"`, and byte-identity vs non-scratch `render_with_context`/`render_since`),
and single-Vec oversized `CK8` storage (`> 262,144` facts, lossless multi-page `Lines`/`Json`
continuation, truncation/eviction, and `0`-alloc next ordinary edits). In `benches/circuit.rs`,
`cb4_since` populates the full `1,024`-revision bounded journal (`journal.base_revision()`), and
`CB4`/`CB5` pre-build `ViewRequest` pools outside timed sections. M1 Max dev measurements
(non-certifying) pass `CB3` (`<= 0.042 us` vs `50 us`), `CB4` (`<= 0.465 ms` vs `0.5 ms` including
whole `1,024`-revision `since` at `0.465 ms` `Lines` / `0.446 ms` `Json`), `CB5` (`<= 0.158 ms` vs
`2 ms`), `CB6 Lines` (`1.40 ms` vs `5 ms`), and `XD9` (`0.048–0.050 ms`), while surfacing `C1.8`
triage findings: `CB10` resident `10k` heap `56,813,879` bytes (`54.18 MiB` vs `40 MiB`, dominated by
`Journal` `32.70 MB` with eager `262,144`-slot `facts_ring` + `Circuit` `22.44 MB`), `CB1`
`move_100_parts_10k` `p99 = 68.03 ms` (`Circuit::update` `~45.5 ms`; `Journal::record`
`0.10–0.24 ms`; `OutlineCache::update` `0.20–0.23 ms`), `CB2` `build` `p99 = 63.50 ms`, and
`CB6 Json` `8.00 ms`. Verified `cargo fmt --all --check`, `cargo clippy` across all 11 non-GPUI
crates `--all-targets -- -D warnings`, `cargo test -p omnia-circuit` (`38` unit + `3` alloc + `8`
bindings + `12` findings + `10` graph + `3` invariants + `25` views + `4` doc = `103` passed),
`cargo test --release -p omnia-circuit --test alloc_circuit` (`3` passed), `cargo deny check`,
`python3 -m unittest discover -s .github/wiki` (`35` tests), and `git diff --check`;
`benches/circuit` was verified locally with `-D warnings`, `--test`, `--bench`, and
`circuit-mem-probe` via a scratch runner because `gpui_apple` lacks macOS Metal toolchain (full
`omnia-bench` CI build/test runs on `windows-latest`). Merged current `origin/main` cleanly;
Rule-1 and zero-`#[allow]`/`#[expect]` scans clean.

2026-12-04 C1.8 needs-human — prepared the one-command Orion reference campaign for `HC2`
(`bash docs/measurements/C1.8/run.sh`) and archive validator/summarizer
(`docs/measurements/C1.8/summarize.py`) with a standalone zero-GPUI runner under
`docs/measurements/C1.8/runner/` (`Cargo.toml`, `Cargo.lock`, `main.rs`, keeping
`crates/omnia-circuit/` and `crates/omnia-bench/` untouched because `benches/circuit.rs` lacks
single-case dispatch and raw CSV export hooks for §2.1 rotating passes). `run.sh` enforces Orion
preflight (`i5-7300U`, DMI `20HES0Y906`, AC online, `performance` governor on every online CPU,
clean checkout with `--untracked-files=all`) before creating any `attempt-*` directory, stages
`rust-toolchain.toml` and `runner/Cargo.lock` with SHA-256 verification and builds two separate
`--release --locked` binaries in `/tmp` staging (uninstrumented timing + `--features mem-probe`),
freezes the 400-invocation 10-pass rotating schedule across 40 cases (`CB1` paired with all 8 `C1.1`
`command-boundary` cases at `1,000` samples/pass with full `Expect` assertions + 6 `C1.7`
`move_100_*` cases, `CB2`, `CB3`, `CB4`, `CB5`, `CB6`, `XD9`, and `CQ7` largest-net / 512-pin
1,535-wire hub / 20k wire-only splits), runs post-timing `CQ1` key churn (`Journal::churn()`) and
`CB10` resident heap, verifies binary SHA-256 and `HEAD` preservation, and executes post-timing
`cargo test --release --locked -p omnia-circuit` (`alloc_circuit` + full suite for
`CB9`/`CINV1`–`CINV10`, `CINV12`–`CINV14`). Recorded non-reference Apple M1 Max `--dev` results
and replayable `raw.tar.gz` in `docs/measurements/C1.8.md` and `docs/measurements/C1.8/local-dev/`
(certifies NO budgets; pinned `rustc 1.98.1`): `CB3` (`0.042 us`), `CB4` (`<= 0.450 ms`,
`cb4_since_lines_10k` tight), `CB5` (`<= 0.154 ms`), `CB6 Lines` (`1.490 ms`), and `XD9`
(`0.087–0.093 ms`) are within targets, while `HC2` triage findings remain on `CB1` (all 14 cases
`0.267–99.53 ms` vs `0.2 ms`), `CB2` (`65.46 ms` vs `< 20 ms`), `CB6 Json` (`8.15 ms` vs `5 ms`),
and `CB10` (`56,813,879 B` / `54.182 MiB` vs `40 MiB`); recorded `CQ7` split tails (`0.082 ms`
`Parts10k` bridged largest net, `0.187 ms` 512-pin / 1,535-wire hub, `0.274 ms` 20k wire-only
chain; `Doc::apply` `0.004` / `0.081` / `0.785 ms`) and `CQ1` key churn (`144` unlabelled rekeys
across `140` revisions, `204` / `3.61%` unlabelled pin-fact churn). Verified `bash -n`, `run.sh
--help`, default Orion preflight refusal on macOS, `python3 -O summarize.py --self-test` (`15`
negative checks), byte-identical `local-dev/raw.tar.gz` replay, `cargo test --release --locked -p
omnia-circuit` (`106` passed), `cargo clippy -p omnia-circuit --all-targets -- -D warnings`,
`cargo fmt --all --check`, `cargo deny check`, `python3 -m unittest discover -s .github/wiki`, and
`git diff --check`; Orion run pending (`HC2` gated). Rule-1 scan clean.

2026-12-08 C1.8 done — Certified `C1.8` (`HC2`, Milestone `C1`) on the Orion reference laptop
(`orion-laptop`, `Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz`, DMI `20HES0Y906`, Arch Linux
`7.2.7-arch1-1`, `7.5 GiB` RAM, AC `Mains` online, `performance` governor on all 4 CPUs across
all 800 before/after snapshots, pinned `rustc 1.98.1` / `cargo 1.98.1`, `--release --locked`) at
clean `main` commit `c2cba529b0c701da045b170ce98c713f135b7329` following the Bucket 1
`omnia-circuit` optimizations in PR #294 (`TIMING_BIN` SHA-256
`1faabaeb10574fe84a9a734b5605d47d47cba1de19d145c5c227753ee02a598c`, `MEM_PROBE_BIN` SHA-256
`cf9a799b772db18e7d4eb3a8f23e7cf63c0f88efb9325561a319f3636b00483a`). Launched remotely per owner
direction (`Reid-Engineered`) via `systemd-run --user --wait` (`omnia-c18-owner.service`): the
timed snapshot envelope spanned `2026-12-08T19:57:32Z`–`2026-12-08T20:05:14Z` (`order.txt`
invocation starts `19:57:32Z`–`20:05:13Z`; final after-snapshot `20:05:14Z`; post-timing checks
started `20:05:34Z`), while the launch operator's unit footer reported `12min 52.108s` total
service runtime (`22min 30.461s` CPU time, `1.3G` peak memory, `0B` swap) and zero SSH polling
during the run with user GUI apps closed (`tailscaled` and idle SSH link corroborated at snapshot
capture times); 1-min `/proc/loadavg` ranged `2.06`–`4.43` (median `2.21`). Archived full Orion
evidence under `docs/measurements/C1.8/orion-2026-12-08/` and updated `docs/measurements/C1.8.md`,
`context-plan.md`, and this roadmap: `CB10` resident `10k` heap `25,549,088` B (`24.366 MiB` vs
`<= 40.000 MiB`: `Circuit` `8,276,768` B / `7.893 MiB`, `Journal` `15,384,864` B / `14.672 MiB`,
`OutlineCache` `1,887,456` B / `1.800 MiB`); `CB2` `cb2_circuit_build_10k` `17.311429 ms` median
p99 (`14.613593..24.978483`, `< 20.0 ms`); `CB3` `0.000038`–`0.000094 ms` (`0.038`–`0.094 us` vs
`<= 50 us`); `CB4` `0.001788`–`0.396605 ms` (`<= 0.500 ms`, incl. `cb4_since_lines_10k`
`0.375487 ms` and `cb4_since_json_10k` `0.396605 ms`); `CB5` `0.147877 ms` `Lines` / `0.130784 ms`
`Json` (`<= 2.000 ms`); `CB6` `2.570377 ms` `Lines` / `2.575883 ms` `Json` (`<= 5.000 ms`); `XD9`
`0.218396 ms` cold / `0.304432 ms` incremental; `CB1` standard (`<= 0.200 ms`) `7/7` pass
(`wire_add/delete` `0.000938`/`0.000977 ms`, `chain_20k_add/delete` `0.060148`/`0.190655 ms`,
`move_100_wires_apply/undo` `0.105653`/`0.041316 ms`, `move_100_mixed_undo` `0.145646 ms`); `CB1`
bulk multi-part & `5k` bridge tier (`<= 3.000 ms` per owner-approved `HC2` disposition,
`2026-12-08`, signed off on PR #297) `7/7` pass (`move_100_mixed_apply`
`0.228656 ms`, `label_bridge_add/delete` `1.293018`/`1.297878 ms`, `move_100_parts_undo/apply`
`1.597274`/`1.864005 ms`, `doc_10k_move_100` `1.867118 ms`, `doc_10k_move_100_connected`
`2.952634 ms`); post-timing `CB9` / `CINV1`–`CINV10`, `CINV12`–`CINV14` release checks passed (`5`
in `--test alloc_circuit` + `127` in `omnia-circuit`: `lib` `54` + `alloc_circuit` `5` +
`bindings` `8` + `findings` `13` + `graph` `10` + `incremental` `4` + `invariants` `3` + `views`
`26` + `doc` `4`, `132/132` total); `CQ1` churn kept `CK1` default (`144` unlabelled rekeys across
`140` revs, `204` / `3.61%` pin-fact churn, `0` evicted/oversized); diagnostic `CQ7` case
(`cq7_wire_only_20k_split`: `CQ7: record`, `Doc::apply` `1.930551 ms`, `Circuit::update`
`0.114663 ms`) and paired `Doc::apply` split tails (`cb1_doc_chain_20k_delete` `2.417806 ms`,
`cb1_doc_label_bridge_add/delete` `1.006351`/`1.455194 ms`) deferred to optional `C5.2`. Applied
owner disposition (`Reid-Engineered`, `2026-12-08`, signed off on PR #297) in
`context-plan.md` (§3 `CB1` bulk tier `<= 3.0 ms`; §14 `CQ1`, `CQ7`). Local checks (docs-only branch
off CI-green `c2cba52`): `summarize.py --self-test`, byte-identical `orion-2026-12-08/raw.tar.gz`
and `local-dev/raw.tar.gz` replays, `.github/wiki` unit tests, `git diff --check`, and Rule-1 scan
passed; full workspace Rust CI left to PR checks. Milestones `C2`, `C3`, `C4`, and `C5.1` are now
unblocked.

2026-12-13 C2.1 done — implemented the composite `context` operation (`CD9`, `CK10`–`CK15`,
`mcp-plan.md` §9) in `crates/omnia-agent`: added `src/schema/context.rs` (`ContextArgs`,
`ContextViewSpec`, `ContextFormat`, `ContextResult` wrapping `omnia_circuit::RenderedView`),
wired `Operation::Context`, `Output::Context`, and `check_limits` (`ContextViews`, `ContextBudget`)
into `src/schema/{mod,request,response}.rs`, added `OpName::Context` (`omnia_context`, tier 0,
read-only/idempotent, doc-scoped) to `src/catalog.rs`, added JSON Schema 2020-12 definitions in
`src/schema/json.rs` (committing `context.{params,arguments,response}.json` and updating
`request.json`, `response.json`, and `*.response.json` to 80 schema files), added `context.rs`
(`CircuitState` + `run` rendering via `Circuit::render_structured`, outer agent envelope reserve
adjustment for `CINV11`, bounded handle prefix fitting for `AmbiguousHandle` and `UnknownHandle`
using `Response::to_json()` byte length + `bound_handles_for_json_budget`, exact cursor/depth
envelope-space `SchemaViolation` paths), and added `circuit: Option<CircuitState>` to `DocEntry`
in `src/service.rs` (eagerly populated on `adopt`, lazily initialized on `bind_doc` so app-mode
tabs outside turns remain supported, incrementally updated via `Journal::update` and
`OutlineCache::update` after `apply`, `undo`, `redo`, and succeeded `apply_job` commits in
`poll_job`, and resynced on `context` if edited directly through `DocHost`). Extended per
coordinator guidance to: (1) `src/error.rs` for `CK12` codes (`stale_cursor`, `unknown_revision`,
`ambiguous_handle {candidate_count, candidates}`), `Limit::{ContextViews, ContextBudget}`, and
`ErrorKind::UnknownHandle {suggestions}` mapping to `unknown_item` (`{suggestions}` for context
handle misses while preserving `{}` on `ErrorKind::UnknownItem` for `nets`), updating
`mcp-plan.md` §9.4 and `context-plan.md` `CK12` accordingly; and (2) minimal mechanical lockstep
updates in `docs/agent/omnia-agent.md` (26 operations, 41 errors, 80 schemas) and re-blessed
`crates/omnia-cli/tests/transcripts/{atc-mcp-01,jobs-handshake,jobs-stateless}.out.jsonl` (leaving
`C2.2` `circuit` deltas and `C2.3` MCP `lines` dual-channel / `omnia://doc/{doc_id}/context` to
those tasks). Added proptest and scenario coverage in `schema/tests.rs`, `service.rs` (`ainv3`),
and `context.rs` (`c2_1_*`, `AINV5`, `AINV11`, `CINV5`, `CINV11`, `CINV13`, `CTC-handle-02`,
`CTC-view-05`). Verified on macOS (non-reference development machine) with pinned `rustc 1.98.1`
and independent review (approved, 0 blockers): zero `#[allow]`/`#[expect]` added; `Rule-1`
neutral-reference scan clean; `cargo fmt --all --check` pass; `cargo clippy -p omnia-agent -p
omnia-circuit -p omnia-cli --all-targets -- -D warnings` 0 warnings; `cargo deny check` pass;
`.github/wiki` `35/35` ok; `omnia-agent` `182/182` ok (`179` lib + `3` `render_svg`); `omnia-cli`
`53/53` ok; `omnia-circuit --test invariants` `3/3` ok (`cinv10` pass under pinned `1.98.1`). Full
GPUI/Windows CI left to PR checks.

2026-12-13 C3.1 done — Implemented authoritative embedded pin roles and pin names (`CK3`, `PD5`,
`XD5`), declared/heuristic net kinds preserving `C1.9` declared ground evidence (`CK4`, `CD13`),
`PD6` effective part values (override else default; unmodelled free-text `value.unparsed` scope),
line-form pin names in `lines/1` (`Outline`, `Net`, `Focus`) while keeping pin numbers in JSON and
`CK2` generated net names plus `<des>.<number>` / `<des>.<name>` handle resolution, and Tier 1
findings (`output.conflict`, `pin.no_connect_wired`, `input.undriven`, with `power.undriven` kept off
per `CQ2` and 1-pin `NoConnect` exempted from `net.single_pin`/`pin.unconnected` per §9.4 /
ERC006) incrementally in `omnia-circuit`. Updated `context-plan.md` (§9.4 `net.single_pin` note,
§12 `tier1_findings` / `all_findings`) and added `CTC-find-02`, full `CTC-gnd-02`, `PD6`/`XD5`,
line-form pin-name view, `CINV8`/`CINV14`, and `CINV6` Tier 1 warm zero-alloc tests. Verified on
macOS (non-reference development machine) with pinned `rustc 1.98.1` (`cargo fmt`, `cargo clippy
-p omnia-circuit --all-targets -- -D warnings`, `cargo test -p omnia-circuit` 133/133 passed,
`cargo test --release -p omnia-circuit --test alloc_circuit` 6/6 passed, `cargo deny check`, and
`python3 -m unittest discover -s .github/wiki`). Review (Claude Opus 5.5, 2026-12-14): owner decided that
`passive` and `power` pins count as drivers for `input.undriven` (section 9.4 amended), so
bias networks and meters across resistors are not reported; the library's VCVS/VCCS `out-`
terminals still carry role `output` and can raise `output.conflict`, left to the owner. After the
change: `cargo test -p omnia-circuit` 134/134 (one test added), `alloc_circuit` (release) 6/6, workspace Clippy clean.

2026-12-15 C2.2 done — Implemented the optional `circuit: {format?, budget?}` request field on
`preview` and `apply` and the optional `circuit` result field (`CD14`, `AINV2`, `AINV7`, `CINV7`,
`CINV11`). `crates/omnia-agent/src/edit_delta.rs` (new) freezes one `RenderedView` `since` delta
per edit under a deterministic result identity (preview id, resolved format, effective budget):
preview computes it on the fork through a lineage-preserving preview update, matching apply
reuses the same frozen pages, and results are stored per session with AK5-cache protection and
256-result unprotected retention. Frozen pages and text fragments use opaque edit-delta cursors
(`e1_`), text handles (`t1_`) and text cursors (`tc1_`) resolved by `context` independently of
live revisions; eviction, document close/session end return `stale_cursor` while replay bytes stay
in the idempotency cache. Oversized edit envelopes return bounded `limit_exceeded
{context_budget}` before commit; requests without `circuit` serialize exactly as before;
`validate`/`apply_job` schemas remain unchanged and reject `circuit`. Committed `preview`, `apply`,
`request`, `response` and `request_status` schemas were regenerated (80 files), MCP transcript
fixtures re-blessed, and `docs/agent/omnia-agent.md`, `CHANGES.md`, `mcp-plan.md` §9.3 and
`context-plan.md` §12 synced. Necessary extensions outside the original Owns list:
`crates/omnia-circuit/src/{update.rs,journal.rs}` add lineage-preserving preview-fork updates
(`Circuit::update_preview`, `Journal::update_preview`) and `render.rs`/`view/mod.rs` add the
doc-free structured `since` renderer (`Circuit::render_since_structured`); no budget threshold
changed. Added `c2_2_*` tests in `context.rs` and `edit_delta.rs` (CTC-apply-01/02 scenarios,
no-op preview/apply, idempotency replay/conflict, both formats, escaped paging, frozen text
handles across later edits, 256-result expiry, document close, bounded over-budget limit before
commit, min/max envelopes, every edit kind, schema refusals, token tamper checks, retention
protection), plus diagnostic `docs/measurements/C2.2.md` (development machine Apple M1 Max:
260-label delta lines 3 pages/18,718 B/15,102 µs, json 5 pages/33,743 B/28,991 µs; certifies
no budget). Mechanical `circuit: None` initializer updates in `crates/omnia-app/src/{agent_host.rs,
approval.rs}` tests and `crates/omnia-bench/{benches/agent.rs,src/agent_load.rs}` followed the
first CI run. Verified with pinned `rustc 1.98.1` on macOS: `cargo fmt --all --check`,
`cargo clippy -p omnia-agent -p omnia-circuit -p omnia-cli --all-targets -- -D warnings`,
`cargo test -p omnia-agent --lib` (189/189), `cargo test -p omnia-agent -p omnia-circuit -p
omnia-cli` (including CLI contract/transcripts), `python3 -m unittest discover -s .github/wiki`
(35/35), and `git diff --check`. Full workspace tests and `omnia-bench` Clippy could not run
locally because `gpui_apple` needs the macOS Metal Toolchain (`xcrun: cannot execute tool
'metal'`; same limitation as C1.7) and `cargo deny check` was blocked by the sandboxed
advisory-db lock; all are left to CI. No dependency added.

2026-12-15 C2.2 done — Review follow-up to the independent review of `#355` by Gemini 4 Neon
(`CD14`, `CINV7`, `CINV11`, `AINV2`, `CK10`, `CK12`). `context` now enforces its effective
budget on frozen pages: a lone over-budget page is `limit_exceeded {context_budget}` naming the
budget it needs. Frozen `e1_` cursors, `tc1_` text cursors (now also accepted as top-level
cursor views) and `t1_` handles resolve inside composite requests. Each takes its `CK10` share
in order, and a page larger than its share becomes a one-line elision whose cursor runs it
alone. Live views render in the bytes left, and the merged response is checked against the
budget. Malformed frozen tokens are `schema_violation` before any `stale_cursor` check, and a
`doc_id` the session never opened is `document_not_found`. `preview` and `apply` reserve the
larger of their two envelopes, so an uncached `apply` pages exactly like its `preview`. Added
`c2_2_cinv11_frozen_continuation_respects_the_context_budget`,
`c2_2_frozen_views_compose_with_live_views_and_stub_when_short_of_share`,
`c2_2_frozen_text_cursor_resolves_as_a_top_level_cursor`,
`c2_2_ctc_apply_01_forks_page_identically_without_a_shared_cache`,
`c2_2_cinv7_frozen_pages_are_identical_on_every_path_and_lossless`,
`c2_2_ainv2_preview_and_uncached_apply_agree_across_page_boundaries` and the property test
`c2_2_prop_preview_apply_agree_and_pages_fit`. The document-close test now closes through
`close` with a real cursor and text handle and checks that replay bytes survive. The budget,
composite, text-cursor, close and boundary tests fail on `07af9caf` and pass here. Added
`omnia-circuit` unit tests for `Circuit::update_preview`, `Journal::update_preview` and
`Circuit::render_since_structured`. No schema file or budget threshold changed. Not done in
this change: the `CK8` journal preallocation per edit-delta build (a diagnostics item, budget
unchanged).

2026-12-15 C2.2 done — Second review follow-up to `#355` by GPT-6.2 Sol (`CK10`, `CK15`,
`CD14`, `CINV11`). Mixed requests now share one `CK10` allocation in request order:
`omnia-circuit` gains `ViewSpec::Fixed {page, stub}`, which places a frozen page in the same
share loop as live views. A view whose share is below CK15's 2,048-byte minimum, or a frozen
page larger than its share, returns its run-alone stub, and actual sizes carry forward. The
agent passes the whole request to that loop (so error paths keep their indices and the separate
reserve and index remap are gone), keeps the lone-page path (`limit_exceeded {context_budget}`)
and still enforces `CINV11` on the merged response. A `doc_id` below the first issued id (`d0`)
is now `document_not_found`. Added `c2_2_ck10_mixed_live_and_frozen_views_share_one_allocation`
and `c2_2_ck10_large_live_view_before_a_frozen_page_is_stubbed_not_refused`. The close test now
requires a real paged `e1_` cursor and checks `d0`. All three fail on `9abe076e` and pass here.
Recorded the frozen format and lone-page rules under CD14 and `ViewSpec::Fixed` in section 12.
The exact-legacy-bytes baseline for CTC-apply-01 remains a non-blocking follow-up.

2026-12-15 C2.2 done — Third review follow-up to `#355` by GPT-6.2 Sol (`CK10`, `CINV11`).
The `omnia-circuit` share loop now reserves the separators between views before it computes
shares, so a share is exactly what its view may spend. A caller-supplied `ViewSpec::Fixed` stub
larger than its share is the new `ViewError::FixedViewTooLarge` (`limit_exceeded`, mapped by the
agent to `context_budget`), never an over-budget success.
- `c2_2_ck10_shares_reserve_view_separators` places a fixed page exactly on the old share. It
  fails without the reservation.
- `c2_2_ck10_oversized_fixed_stub_is_refused` covers the oversized stub.
- `c2_2_ck10_share_loop_needs_no_guard_at_any_budget` sweeps mixed requests byte by byte from
  4,096 to 9,000 bytes. It shows the CINV11 guard never replaces a kept page. Its document
  revision leaves the envelope shorter than the reserve, so the circuit test, not this sweep,
  pins the separator.

2026-12-15 C2.2 done — Fourth review follow-up to `#355` by GPT-6.2 Sol (`CK10`, `CINV11`).
`budget_for_agent_envelope` now compares the complete empty agent response with the share
loop's 96-byte envelope reserve. It had subtracted the circuit's own `{"views":[]}` first, so a
nine-digit revision left one byte allocated that the response could not spend.
- `c2_2_ck10_agent_envelope_is_fully_reserved` checks doc-id and revision widths up to
  `u64::MAX`.
- `c2_2_ck10_wide_revision_needs_no_guard` binds a document at revision 100,000,000 and sweeps
  `[outline, frozen]` budgets byte by byte, checking that the CINV11 guard never replaces a kept
  page.
Both fail with the old formula. Live-only outputs and CLI transcripts are unchanged.

2026-12-15 C2.2 done — Fifth review follow-up to `#355` by GPT-6.2 Sol (`CK10`, `CINV11`).
The 4,096-byte request floor raised the agent's lowered render budget back up, so a
minimum-budget request still allocated one byte the wire could not spend. `omnia-circuit` gains
`RenderBudget::BytesWithEnvelope {bytes, envelope_reserve}`. It applies the same floor and range
check to `bytes` and holds `envelope_reserve` back after the floor, and the agent passes its
extra envelope bytes through it.
- `c2_2_ck10_minimum_budget_packing_needs_no_guard` walks a frozen continuation byte by byte
  through the last spendable byte of a 4,096-byte `[outline, frozen]` request on a nine-digit
  revision. It uses 92, 93 and 94 padded labels to cover every residue. It fails with the old
  floor.
- Correction to the previous entry: live-only output is not byte-identical at every budget.
  Reserving the full envelope moves CK15's share boundary by one byte where the agent response
  is wider than the reserve. For example, on a revision-100,000,000 sheet `[since, outline]` at
  4,193 bytes now stubs `since`, because its corrected share is 2,047 bytes. The CLI
  transcripts and existing context tests are unchanged.

2026-12-15 C2.2 done — Sixth review follow-up to `#355` by GPT-6.2 Sol (`CK10`, `CINV11`).
`RenderBudget::BytesWithEnvelope` now refuses a reserve above `MAX_ENVELOPE_RESERVE` (256
bytes) with `ViewError::EnvelopeReserveTooLarge` (`limit_exceeded`). So at least 3,840 bytes
always remain for views and their mandatory output, and a large public reserve can no longer
produce an over-budget success on the composite or the standalone `since` path. The agent's
own reserve is a few dozen bytes even at `DocId(u64::MAX)` and revision `u64::MAX`.
- `c2_2_ck10_envelope_reserve_is_capped` covers both paths and the cap itself.
- `c2_2_ck10_agent_reserve_is_within_the_renderer_cap` checks the agent's reserve.
Section 12 now lists `BytesWithEnvelope`, the cap and the new error.
Qualifying the previous entry: the live-only CK15 boundary moves by exactly the agent's extra
reserve, which grows with the doc-id and revision width. On `d2` it is one byte at revision
100,000,000 (4,193 bytes) and four bytes at revision 10,000,000,000 (4,196 bytes).

2026-12-15 C2.3 done — `omnia_context` over MCP, in `crates/omnia-cli/src/mcp.rs` (`CD9`, `CD10`,
`CQ3`, `CB11`, `CINV11`). The tool was already listed from the catalog; this task adds the
result channels, the examples and the resource. A successful `lines` response puts the compact
lines in both channels: `structuredContent` stays the 9.1 envelope (views hold `lines`) and the
text block is every view's `lines` joined by newlines (`context_lines_text`). Errors, `json`
rows, an empty view list and a response that mixes frozen `lines` pages with live `rows` keep the
serialized JSON text copy (the C2.2 note "reconciled in C2.3": a joined text would drop the
rows). The `omnia_context` description gains five worked `arguments` examples and the channel
contract, appended by `tool_description` in the CLI; the catalog text in `omnia-agent` is
unchanged and the AINV11 test now checks that the CLI text starts with it. The
`omnia://doc/{doc_id}/context` resource is an empty-`views` `context` call in `lines` format at
the default budget, `text/plain`, listed, templated, readable and subscribable in all three AK1
revisions, with `updated` on every revision change (`resources_read` now takes `&mut self` to
run the call). Exact transcripts for all three revisions, each with one request per CK12 error
(`ambiguous_handle`, `unknown_revision`, `stale_cursor`) plus an `unknown_item` suggestion
error, are in `crates/omnia-cli/tests/context-transcripts/` and run against the spawned binary
in `crates/omnia-cli/tests/context_mcp.rs`, not in `tests/transcripts/`: cursors embed the
document lineage (a per-process counter), so the in-process transcript suite, which shares a
process with other tests, cannot hold them (deviation from the Owns wording, `context-plan.md`
CD10 updated). Tests (`CTC-mcp-01`): exact bytes; text equals the joined structured lines;
structured results validate against the `context.response` schema; each channel at most 12,288
bytes by default and 32,768 at the maximum budget, following every cursor over a 400-part sheet;
escaped quotes, newlines and non-ASCII keep both channels equal; the tool list order is fixed
(26 tools, `omnia_context` last) and the examples decode; the resource equals the empty-`views`
text; and negative control: forcing the JSON text copy fails four of the six integration tests.
`atc-mcp-01`, `jobs-handshake` and `jobs-stateless` transcripts were re-blessed for the new
description and the resource template. `mcp-plan.md` 10.1 and 10.2, `context-plan.md` CD10,
section 11.4 and section 15, and `docs/agent/omnia-agent.md` synced. Round trip measured on
macOS only (Apple M1 Max, release build, AC power, 1,000 samples per case): summary 1,555 B p50
176 µs, 12 KiB outline 24,170 B p50 297 µs, 32 KiB outline plus findings 64,592 B p50 758 µs, in
`docs/measurements/C2.3.md`; certifies no budget. The Windows run is not done: the Windows
machine did not answer a ping, so it waits for that machine. Verified with pinned `rustc
1.98.1` on macOS: `cargo fmt --all --check`, `cargo clippy -p omnia-cli -p omnia-agent -p
omnia-circuit -p omnia-doc --all-targets -- -D warnings`, `cargo test -p omnia-cli`,
`cargo deny check`. Full workspace tests and `omnia-bench` Clippy could not run locally because
`gpui_apple` needs the macOS Metal Toolchain (same limitation as C1.7 and C2.2); left to CI. No
dependency added. The owner accepted the Windows round-trip deferral at merge (2026-12-15); the
labelled Windows run is a follow-up for when that machine is reachable. Independent review
(approve-with-comments) follow-ups: M1, choose the text channel from the requested format
rather than view contents (or document the content rule in mcp-plan.md 10.1 and CD10 and test
both frozen-page directions); L1–L5 stay open in the review threads.
2026-12-15 C3.2 done — Tier 2 findings (`CD11`, `CK5`, `CB7`, `CINV2`, `CINV3`, section 9.4).
New `crates/omnia-circuit/src/findings_lazy.rs` with `Circuit::tier2_findings(&mut self, doc,
symbols) -> Result<Findings, Stale>` and `tier2_cached_revision`: computed on the first request
at a `(lineage, revision)` and cached for it, refused as `Stale` on any other state. The plan
listed only the ids and severities, so section 9.4 now defines the four rules (`dc_path.none`,
`power.via_capacitor_only`, `ground.fragmented`, `source_loop`) and the conduction model they
read from each part's embedded definition and pin roles; `CTC-find-05` is new; section 12 and
`CD11` carry the signature.
- Deviation, signature: `findings(Tier::Tier2)` cannot compute (it has no document and the circuit
  keeps no part kinds), so it stays empty and the doc-taking call is new. Tier 2 is not in
  `all_findings`, `finding_tier_counts` or the `findings` view, which keep `tier2: 0` and
  byte-identical output (tested). Wiring it into the view, counts and the agent contract is for
  C3.3 or the owner of `view/`; logged here, not done.
- Deviation, files: one field (`Tier0State::tier2`) and a comment in `findings.rs`, and the `mod`
  line in `lib.rs`, beyond `Owns`. Needed to hold the cache; no behaviour of tiers 0 and 1 changed.
- Tests, `crates/omnia-circuit/tests/findings_lazy.rs` (17): positive and negative fixture per
  rule (`CTC-find-05`); canonical order; cache, stale refusal and warm zero-allocation with a
  negative control (`CINV6`); no change to existing tiers or views; `CINV3` build-order independence
  and an independent label-sheet oracle (proptest, 96 cases; oracle's bridge test is
  remove-and-reconnect, not the engine's lowlink search); a 3,000-sheet check that the generator
  reaches every rule; `CINV2` incremental equals rebuild over label, delete, move, undo, redo.
- CB7, non-reference (this Mac, Apple silicon, release, scratch harness compiling the bench
  function and `generate.rs` unchanged; `omnia-bench` itself cannot build here, no Metal toolchain,
  so the new `bench_cb7_tier2` is left to CI and the reference machine). Full recompute, 200
  observations, p50 / p99: `Modelled10k` 0.44 / 0.47 ms (0 findings), `Parts10k` 0.36 / 0.39 ms
  (423 findings), a connected 10,000-part label ladder 1.00 / 1.10 ms (3,313 findings); cached
  repeat about 2.6 ns. All far under the 10 ms CB7 budget, which certifies nothing from this
  machine (hard rule 3). Reference-machine record belongs to C3.3 / HC4.
- Checks run locally: `cargo fmt --all --check`; `cargo clippy -p omnia-circuit --all-targets -- -D
  warnings`; `cargo test -p omnia-circuit`. Left to CI: workspace clippy, `omnia-bench` clippy,
  `cargo test --workspace` and `cargo deny check` (GPUI crates do not build on this Mac; no
  dependency added).
Independent review (approve-with-comments) follow-ups, recorded at merge with owner approval
(2026-12-15): M1, fixtures and oracle for the rest of the conduction table (`.model` M, C, S and
controlled sources); M2, compare `ground.fragmented` handles, not only their count; M3, decide
`.model` S and add it to section 9.4; M4, bucket capacitor feeders or add a capacitor-fed power
case to CB7; M5, define the `source_loop` group. L1–L4 stay open in the review threads.

2026-12-15 C4.1 done — Patterns and matcher (`CD12`, `CK6`, `CK11`, `CB8`, `CINV8`).
*Superseded in part (annotated 2026-12-16): the CB8 numbers and the CB1 note below are replaced
by the 2026-12-16 entry and `docs/measurements/C4.1.md`; the coverage claims are corrected
there.*
`omnia-circuit` gains `recognise.rs` (a `Recognition` beside the `Circuit`, updated after
`Circuit::update` with the same `Change`) and `src/patterns/` (the library as data: slots, net
rules, role-class edges). Eleven kinds: divider, RC and LC low- and high-pass, pull-up,
pull-down, decoupling, op-amp inverting, non-inverting and follower. Searches are anchored at
slot 0, walk only non-hub nets, and stop at 10,000 steps per anchor and pattern, listing the
anchor as truncated. Local rematch reruns the edit's core plus its non-hub neighbours; a hub
whose class changed adds every part on it. Context-plan CD12, the `S` row of 9.2, CINV2, CINV3
and section 12 record the design and API.
- `CTC-rec-01` passes; every pattern has positive, negative and symmetric fixtures (every
  two-terminal part reversed end for end; the follower has none to reverse); name-only ground gives `heuristic`; unmodelled parts never match.
- CINV2 (256 cases with edits, value and definition swaps, undo and redo) and CINV3 (256 cases,
  reversed insertion) property tests in `tests/recognise.rs`, kept out of the shared suites so
  they don't conflict with parallel C3.2 work; CB9 warm rematch allocates nothing.
- CB8 bench cases run on a 10,000-part recognition sheet built in the bench (5,000 structures),
  because the stress sheets share no nets between parts. Non-reference (macOS development
  Mac, not Orion; certifies nothing): rematch after one part move p99 0.075 ms apply and undo;
  full pass p50 2.07 ms. The existing CB1 bench setup panics at `warm apply` on this machine,
  in code this change does not touch; not investigated. Rule-1 scan of the plan and roadmap
  changes: clean.

2026-12-15 C4.1 done — Review follow-up to `#361` (independent review, request-changes: 5
medium, 5 low).
- **M1 (bug).** `Recognition::update` rematches locally only for a real edit (`dirty` set).
  Before this, a validated no-op arriving while the recognition lagged the circuit could reuse
  the earlier edit's `derived_*` lists and leave a stale order. Regression test:
  `cd12_lagging_validated_noop_is_a_full_pass` (it fails without the fix).
- **M2.** Structures store `changed_at` with CD5 backdating:
  `cd5_structures_store_changed_at_with_backdating`.
- **M3.** The locality rule that one-hop rematch relies on is now written in CD12 and enforced by
  `pattern_is_local`: a unit test over every pattern, a negative test with a two-hop slot, and a
  debug assertion at build.
- **M4, L1, L4.** The CINV2 generator adds designator and label `SetText` renames, duplicate
  designators and stacked identical parts, and asserts a count per operation. CINV3 adds the
  same tied groups and duplicates plus a quoted net key, and maps ids to outline-order ranks
  with ascending id inside tied groups. Rule 21 deviation, recorded here: recognition's CINV2
  and CINV3 tests stay in their own file rather than the shared suites, to avoid conflicts with
  the parallel C3.2 work; the generators now cover what the shared ones do. The Owns line lists
  the test file and the other additions.
- **M5.** The CB8 numbers are re-measured from committed code with
  `docs/measurements/C4.1/run_cb8.sh`, which uses the new `OMNIA_CIRCUIT_CASES=cb8` switch;
  record in `docs/measurements/C4.1.md`. Non-reference (development Mac, M1 Max, AC power;
  certifies nothing): rematch p99 0.077 ms on apply and 0.078 ms on undo; full pass p50 2.09 ms.
  The first numbers came from a scratch edit of `bench()`. The CB1 setup panic is
  `Follow(NoRoute …)` from the 100-part `Move` on `Parts10k`, outside this task.
- **L2.** Tests now cover a skipped revision, a lineage change and a rebuilt circuit (all
  `Rebuilt`), and the exact `S truncated` line.
- **L3.** `update` refuses a circuit that does not describe the document
  (`RematchOutcome::Stale`, nothing changes).
- **L5.** The pattern tables and the MAX constants are crate-private; section 12 lists the
  public surface.

2026-12-16 C4.1 done — Round-2 review follow-up to `#361` (5 medium, 11 low).
- **R2-M1 (bug).** A circuit rebuilt at the recognition's revision was accepted as `NoOp`,
  although its row layout differs. Fix: `Circuit` gains `build_id` (one field in `graph.rs`,
  outside Owns: the only way to tell builds apart). The recognition records it, and a circuit
  from another build is a full pass, at the same revision or after advancing. Tests:
  `cd12_same_revision_rebuild_is_a_full_pass` and `cd12_rebuild_then_advance_is_a_full_pass`;
  both fail without the check.
- **R2-M2 (bug).** `ext`-only edits are now real edits for the local path (`dirty` set or
  `ext_changed`). Test: `cd12_ext_only_edits_are_local_in_sync_and_full_when_lagging`.
- **R2-M3 (bug).** CD5 equality now uses a fingerprint of the nets' keys, never rows. A survivor
  on a hub re-keyed in place is restamped (per-row key snapshot). Stamp lookup is a binary
  search. Tests: `cd5_hub_rekey_restamps` and `cd5_pin_anchor_key_change_and_row_reuse_restamp`.
  The first fix, which stored the four keys, made structures about three times larger and the
  CB8 rematch about three times slower (p50 0.145 ms). That was caught by the re-measurement and
  replaced by the fingerprint, which keeps `Structure` `Copy`.
- **R2-M4.** Correction to the 2026-12-15 follow-up: it said "a count per operation" and that
  the generators "cover what the shared ones do". Neither was true then: placement, wires and
  value `SetText` were missing, and only six aggregates were counted. Now CINV2 applies 14
  operation types (value `SetParam` and `SetText`, `PlacePart`, part `Delete` and `Move`,
  `AddWires`, wire `Delete`, `AddLabel`, label `Delete` and `SetText`, designator `SetText`,
  `SetPartDef`, undo, redo) and asserts that each one applies at least once. A recognition
  capped at 6 steps runs beside the default one and must truncate. Seeds are pinned
  (`PROPTEST_RNG_SEED` overrides). The rule-21 deviation (own file, not the shared suites)
  stands.
- **R2-M5.** `run_cb8.sh` hardened:
  - bash with `set -euo pipefail`;
  - refuses uncommitted `crates/` or lock changes, a manifest that already names `gpui_apple`,
    and any rustc other than the pin;
  - restores its own saved copies of the manifest and lock file;
  - clears Criterion's CB8 baseline, writes a provenance header (UTC date, HEAD, command,
    machine, power, rustc), and replaces the raw file only on success.

  Re-measured from `dcf195c5` (non-reference, M1 Max on battery; certifies nothing): rematch p99
  0.081 ms on apply and 0.079 ms on undo, full pass p50 2.16 ms.
- **Lows.**
  - L1: CINV3 ranks by symbol name, then id. It guards tied groups, quoted keys and `net:pin:`
    keys, and adds a wired-tap reversal test.
  - L2: provenance header in the raw file.
  - L3: CB1 cause reworded.
  - L4: the CB8 bench asserts `Local` and that every move applies.
  - L5: `OMNIA_CIRCUIT_CASES` rejects unknown names, treats empty as unset, and maps
    `cb5`/`cb6` to the `cb4` group.
  - L6: `pattern_is_local` checks bounds and that every internal net is bound by slot 0.
  - L7: `build` and `write_lines` preconditions are debug-checked and documented.
  - L8: the stale test compares lines and stamps.
  - L9: same-lineage full passes backdate (CD5 and CD12 agree).
  - L10: the first entry is annotated.
  - L11: §5 gives the channel hash to `channels.rs` (C4.2).

2026-12-16 C4.1 done — Round-3 review follow-up to `#361` (1 medium, 9 low; every round-2 thread
resolved).
- **R3-M1.** `run_cb8.sh` cleans up exactly once, from its `EXIT` trap. It restores the manifest
  and lock file only if it saved them and always removes its temporary directory. Exit statuses:
  2 for a refusal, cargo's status for a failed run, 130 for SIGINT, 143 for SIGTERM. Checked by
  hand (all paths in `docs/measurements/C4.1.md`): uncommitted input and existing `gpui_apple`
  refusals, SIGINT and SIGTERM during the build, and a full run.
- **R3-L1.** The script refuses uncommitted build inputs (`crates/`, `Cargo.toml`, `Cargo.lock`,
  `rust-toolchain.toml`, `.cargo/`) and lists them in the header.
- **R3-L5.** The header records memory, power mode and governor, and every row of the machine
  table now comes from it. Re-run from `4a7a9fc9` (non-reference, M1 Max on battery; certifies
  nothing): rematch p99 0.077 ms on apply and on undo, full pass p50 2.06 ms. The recognition
  code is unchanged since `dcf195c5`.
- **R3-L2.** `build_id` is documented as a build-lineage identity: clones and `update_preview`
  keep it. A recognition must not be paired with a preview-derived or diverged clone (code doc
  and CD12).
- **R3-L3.** CINV2 counts only real edits per operation. It asserts that every in-sync real edit
  is rematched locally and that every validated no-op is a `NoOp`.
- **R3-L4.** New `cinv3_rank_orders_symbol_name_before_id`: an inductor and a resistor that tie
  on designator and value, where name order and id order disagree. The `make_spec` comment is
  corrected.
- **R3-L6.** New `cd5_row_reuse_never_carries_a_stamp`, a genuine reuse case. A rename merges the
  follower's `in+` into `B`, which survives in the follower's row; a second rename creates a net
  in the row `B` retired. It fails if equality compares rows. The old test is renamed
  `cd5_pin_anchor_key_change_restamps` and its reuse claims are removed; both CD5 tests now
  assert equal lengths before comparing.
- **R3-L7.** The skipped-revision fallback restamps the changed divider and keeps the unchanged
  decoupling capacitor's stamp.
- **R3-L8.** `with_step_limit` states the precondition (doc and §12).
- **R3-L9.** §12 field summaries list `build_id`, `net_keys_seen` and `key_print`.

2026-12-16 C3.3 needs-human — Prepared the one-command Orion reference campaign for `HC4`
(`bash docs/measurements/C3.3/run.sh`), archive validator/summarizer
(`docs/measurements/C3.3/summarize.py`), and standalone zero-GPUI runner under
`docs/measurements/C3.3/runner/` (`Cargo.toml`, `Cargo.lock`, `main.rs`, keeping
`crates/omnia-circuit/`, `crates/omnia-agent/`, `crates/omnia-cli/`, and `crates/omnia-bench/`
untouched). `run.sh` enforces strict Orion preflight (`i5-7300U`, DMI `20HES0Y906`, AC online,
`performance` governor on every online CPU, clean checkout with `--untracked-files=all`) before
creating any `attempt-*` directory, stages `rust-toolchain.toml` and `runner/Cargo.lock` with
SHA-256 verification and builds one uninstrumented `--release --locked` binary in `/tmp`, freezes
the 290-invocation 10-pass rotating schedule across 29 timed cases (`CB1` standard `<= 0.2 ms` and
`HC2` bulk `<= 3.0 ms` across unmodelled `Parts10k`, `20k`-chain, `5k`-bridge, `1`-pin
`Modelled10k` including `cb1_modelled_10k_tier1_toggle`, and connected multi-pin role-bearing
`connected_roles_10k` with `cb1_connected_roles_10k_wire_add` toggling `output.conflict` and
`cb1_connected_roles_10k_wire_delete` toggling `input.undriven`, plus `W5.1`-valid `Move`
selection; and `CB7` Tier 2 full recompute `<= 10.0 ms` and cached repeats across `Modelled10k`,
`Parts10k`, `ladder_10k`, and `cap_power_10k` exercising all four Tier 2 rules with 3,440
capacitors), runs the post-timing `c3_findings_counts` probe verifying active Tier 1 and Tier 2
rules, checks binary SHA-256 and `HEAD` preservation, and executes post-timing
`cargo test --release --locked --offline -p omnia-circuit` via `run_in_dir` (`alloc_circuit`,
`findings`, `findings_lazy`, full crate). `summarize.py` validates Orion `i5-7300U` / `20HES0Y906`
provenance on reference archives and rejects duplicate archive metadata members (`23` negative
self-test rejections). Added the `## Circuit findings` section to `docs/agent/omnia-agent.md`
covering all Tier 0 (`11` rules), Tier 1 (`3` active rules + `power.undriven` off per `CQ2`), and
Tier 2 (`4` rules, marked `implemented (read in code)` with a footnote noting `17` automated
`omnia-circuit` tests until `view/` wiring exposes `tier2` in `omnia_context`), with severities,
evidence tiers, and the `sim_erc` crosswalk (`XD6`). Rebased onto `origin/main` (`0eece3fb`, C4.1)
and recorded NON-CERTIFYING Apple M1 Max (`macOS 27.2.1`, battery power, `DEV_MODE=1`, pinned
`rustc 1.98.1`) results and replayable `raw.tar.gz` in `docs/measurements/C3.3.md` and
`docs/measurements/C3.3/local-dev/`: all four `CB7` full-recompute cases pass with ~`10×` or more
headroom (`0.430–1.006 ms` p99 vs `<= 10.0 ms`; cached repeats `0.000042 ms`), both connected
role-bearing multi-pin Tier 1 cases pass (`0.007458 ms` / `0.007208 ms` p99 vs `<= 0.200 ms`), and
`19/21` `CB1` cases pass, while two `CB1-standard` cases exceed `0.200 ms` on M1 Max dev and stay
flagged for `HC4` Orion triage: `cb1_modelled_10k_tier1_toggle` (`0.275208 ms` p99 — caused by
general single-label net-merge work on `10k` sheets such as Tier 0 `net.single_pin`/`pin.unconnected`
retraction rather than Tier 1 `output.conflict`) and `cb1_move_100_mixed_10k_undo` (`0.873813 ms`
p99, `0.271251 ms` p50 — a `W5.1`-redefined workload matching `C1.8`'s `25`-paired/`25`-detached
split via `25` parts with both attached wires plus `25` `W5.1`-valid detached parts, still
detaching `50` wires under `detach_follow()`). Post-timing release checks passed `234/234`
(`alloc_circuit` 6, `findings` 16, `findings_lazy` 17, full `omnia-circuit` 195). Follow-up logged
for `omnia-bench` / `C1.7` owner (`AGENTS.md` step 4): `crates/omnia-bench/benches/circuit.rs:443-452`
(`bench_cb1_update`) fails at runtime under `W5.1` (`Follow(NoRoute)` / `Capture`) when moving
`PartId(0..100)`, `WireId(0..100)`, and the `C1.8` mixed list. Orion run pending (`HC4` gated;
AGENTS hard rules 3 & 4). Rule-1 scan clean.

2026-12-16 C2.4 done — Implemented the deterministic circuit question set and CI proxy in
`crates/omnia-circuit/tests/questions/` (`main.rs`, `sheets.rs`, `oracle.rs`, `proxy.rs`,
`questions.rs`) and recorded raw payloads, reproducible script, and token measurements in
`docs/measurements/C2.4/` (`responses.jsonl`, `measure_tokens.py`) and `docs/measurements/C2.4.md`
(`context-plan.md` §10, `CB11`, `CB12`, `CD10`, `CD14`, `CK9`, `CINV9`, `CQ6`). Covers all 7
question families (`orientation`: 13, `attribute`: 11, `node_incidence`: 11,
`terminal_neighbours`: 11, `equivalence`: 10, `absence`: 10, `edit_verification`: 11) across 23
sheets: 20 hand-built circuits (`hb01`–`hb20`: voltage divider, RC/LC filters,
inverting/non-inverting/cascaded op-amps, 4- and 8-channel arrays, multi-rail power tree, 36-pin
`CK7` hub decoupling array `hb10_decoupling_hub_36pins`, unconnected-pin / `NoConnect` audit,
missing ground / name-only hint, `"0"`-label ground + `AGND`, duplicate/blank designators,
multiple/case labels + dangling label + wire island, Tier 1 role conflicts, BJT common-emitter,
MOSFET half-bridge, optocoupler isolation, `CK9` quoted/escaped values and unlabelled anchor net)
plus the generated `100`, `1k`, and `10k` benchmark sheets (reproducing `omnia-bench/src/generate.rs`
at seed `42` and verified against frozen 64-bit FNV-1a fingerprints `0x30a133dcd0493e6c`,
`0xf5c4aef3720022c0`, `0x8e2c84ae42a7d2b6`, keeping `omnia-circuit` free of GPUI/bench
dependencies). `77` unique questions (`79` rendered calls) pass `100%` against independent
`DocOracle` answers parsed via `omnia_circuit::parse_lines` (`CINV9`), with `CD10`
structured-lines parity, `CheckHeader` binding `match=yes`/`match=no` with `left=`/`right=` on the
same `= check` header, `ExactFindingSet` on `hb11`, non-elided `findings`-view enforcement on
`AbsentFinding`, `CB11` checks on all channels (`<= 12,288` B default, including serialized
`structured_lines_json.len()`), `CB12` call counts (orientation `1 <= 1`, local families
`1..=2 <= 2`, edit verification `0 == 0` extra calls via `CD14` `since` deltas; `CallPlan::EditDelta`
tests `omnia-circuit`'s `since` delta path with `CIRCUIT_ENVELOPE_RESERVE_BYTES = 96` `CK10` due
to `CINV1`, while `omnia-agent` `preview`/`apply` envelope budgeting is verified by `C2.2` tests),
byte-identical determinism across repeated runs and from-scratch rebuilds (masking per-`Doc`
`DocLineage` cursors), and negative controls for wrong values, swapped `match=yes`/`match=no` on
one call, false/unrendered/elided `AbsentFinding`, incomplete `ExactFindingSet`, over-budget
channels (including raw `structured_lines_json.len()`), and `CB12` call-count violations.
Measured bytes and tokens on macOS (non-certifying dev machine: Apple M1 Max, 32 GiB RAM,
macOS 27.2.1, Battery Power 50%, pinned `rustc 1.98.1`, `--release`) using `measure_tokens.py`
over `responses.jsonl` with 248k-vocab byte-level BPE (`qwen4` GGUF metadata, 247,587 merges),
deterministic `cl100k_base` pre-tokenization regex lower bound, and deterministic ASCII structural
tokenization: `lines/1` measures `1.536–3.750` B/tok (median `2.440`, mean `2.457`, p95 `3.401`,
pooled `1.891`) under `qwen4` BPE and `1.823–3.871` B/tok (median `2.740`, pooled `2.385`) under
`cl100k_base` pre-tokens (UB); local queries take `32–306` BPE tokens (`105–645` B), full 12 KiB
pages take `4,011–7,598` BPE tokens (`< 10,000`), while a 32 KiB `outline` page projects above
`10,000` tokens (`CQ6` note recorded in `context-plan.md` §3 and §14 with all thresholds unchanged
for owner disposition at `HC3`). Local checks: `cargo fmt -p omnia-circuit --check` (`--all --check`
only flags pre-existing `origin/main` `crates/omnia-agent/src/schema/codec.rs`), `cargo clippy -p
omnia-circuit --all-targets -- -D warnings`, `cargo test -p omnia-circuit` (`170/170` passed across
lib/doc/integration suites including `questions` `5/5` in `1.69 s` debug and `1` ignored dump;
`invariants.rs` `2/3` passed with pre-existing `cinv10_clippy_rejects_all_hash_iteration_paths`
failing under Cargo 1.98 `build-dir` layout), `cargo test --release -p omnia-circuit --test
questions` (`5/5` passed in `0.26 s`), `python3 docs/measurements/C2.4/measure_tokens.py` (with and
without `--gguf`), `cargo deny check` (`advisories/bans/licenses/sources ok`), `python3 -m
unittest discover -s .github/wiki` (`35/35`), `git diff --check`, and Rule-1 neutral-reference scan
passed; workspace GPUI/`omnia-bench` checks left to CI (`gpui_apple` needs macOS Metal Toolchain).
No dependency added; zero `#[allow]`/`#[expect]` added.

2026-12-16 C4.2 done — Repeated channels (`CD12`, `CTC-rec-02`, `CINV3`). Added
*Superseded in part (annotated 2026-12-16): the hash mixing, net labels, value comparison and
`Channels::build` signature below are replaced by the review-follow-up entry below.*
`crates/omnia-circuit/src/channels.rs` (`pub mod channels;` in `lib.rs`): a channel is one
recognised structure instance; its topology graph labels part nodes by part kind, net nodes by
the pattern's net rule (internal, ground, power, non-ground), and edges by pin role class. A
fixed, versioned Weisfeiler-Lehman hash (`CHANNEL_HASH_VERSION = 1`, `rustc_hash::FxHasher`, no
random seed, architecture-independent `u32` counts) proposes `same topology` groups with values
ignored, and a value-aware hash proposes `identical` groups. Every hash group is confirmed by an
exact labelled-graph isomorphism check before it is reported, so a forced topology-hash collision
between `rc_lowpass` and `rc_highpass` (or a forced value-hash collision between different
resistor values) splits rather than merges. Only repeated topology groups (two or more channels)
are returned; within a topology group the largest confirmed value class is the reference (ties
by first recognition order) and channels outside it are `Outlier`s listing each differing part
value against the reference. Output order is deterministic (`CINV3`): groups by first member's
recognition order, members and identical groups by recognition order, differences in slot order.
Unit tests in `channels.rs`: `ctc_rec_02_eight_rc_channels_one_with_a_different_resistor`
(eight `rc_lowpass` structures, one `same topology` group of 8, one `identical` group of 7, the
odd channel's `R5 = 4.7k` reported against the reference `10k`), forced topology- and
value-hash-collision fixtures, and the version/topology-vs-value hash check. Plan updated
(outside the task's Owns line, as C4.1 did): `context-plan.md` §12 lists the channel API and
`CD12` records the as-built channel definition and labels. Checks on this macOS development
machine (non-reference; pinned Rust `1.98.1`): `cargo test -p omnia-circuit` passes except the
pre-existing `cinv10_clippy_rejects_all_hash_iteration_paths` (Cargo 1.98 build-dir layout, same
failure logged by C2.4), `cargo clippy -p omnia-circuit --all-targets -- -D warnings` passes,
`cargo fmt --all --check` only flags the pre-existing `crates/omnia-agent/src/schema/codec.rs`
diff, `rustfmt --check` on the touched Rust files passes, `python3 -m unittest discover -s
.github/wiki` (35/35) and `git diff --check` pass; `cargo deny check` could not acquire the
read-only advisory database lock in this session, and workspace clippy stops on the pre-existing
`crates/omnia-plugin/src/trust.rs` `needless_bool` lint; both are left to CI. No dependency
added; zero `#[allow]`/`#[expect]` added. Nothing measured.

2026-12-16 C4.2 done — Review follow-up to #366 (`CD12`, `CTC-rec-02`, `CINV3`; independent
review by Claude Opus 5.5, four important findings and three nits, all addressed). The
versioned channel hash now uses FNV-1a mixing written in `channels.rs` over explicit
little-endian bytes and length-prefixed strings, with no dependency or std `Hash` impl, and
`cd12_hash_values_are_pinned` pins the hash of a known channel. The graph hashed and confirmed
by isomorphism is now the instance's graph: net nodes carry the pattern rule, the actual
`NetKind`, and the CK1 key of a hub/rail (absent for internal and ordinary signal nets), so
same-kind channels on different rails split (`cd12_rail_identity_separates_topology`) and a
hash collision between instance graphs can be caught. Values are canonicalised from the
resolved PD6 `ParamValue` (real numeric bits, with `-0.0` normalised) for both hashing and
comparison; display text is only reported in `ValueDifference`
(`cd12_values_compare_by_parsed_value`: `10000` equals `10k`). `Channels::build` now takes
`&Doc`, skips a structure whose part has no circuit row and lists its anchor in
`Channels::skipped` instead of substituting an empty value. Grouping resets its value-class
list per value-hash bucket and caches part/net permutation tables once, removing cross-bucket
comparisons and per-call permutation allocation. Collision and hash tests cite `CD12`, and
`cinv3_channels_rebuild_in_reverse_order` proves insertion-order independence by designator.
Plan updated (`context-plan.md` `CD12` as-built paragraph and §12 `Channels::build`/`skipped`
signature). Checks on the same macOS development machine (non-reference; pinned Rust
`1.98.1`): `cargo test -p omnia-circuit --lib` (`73/73`, including channels `8/8`),
`cargo clippy -p omnia-circuit --all-targets -- -D warnings`, `rustfmt --check` on the touched
Rust files, `python3 -m unittest discover -s .github/wiki` (`35/35`) and `git diff --check`
pass. The pre-existing environment failures from the first entry are unchanged and left to CI:
`cinv10_clippy_rejects_all_hash_iteration_paths` under the Cargo 1.98 build-dir layout, the
`omnia-agent` `codec.rs` fmt diff, the `omnia-plugin` `needless_bool` lint, and `cargo deny`'s
read-only advisory database lock. No dependency added; zero `#[allow]`/`#[expect]` added.
Nothing measured. CI's windows-latest clippy (Rust 1.98.0) then rejected two
`needless_range_loop` sites in `part_isomorphism` that the local run had passed; both loops now
iterate the permutation maps directly, with no `#[allow]` added.

2026-12-17 C5.2 needs-human — Implemented both `context-plan.md` §11.1 connectivity refinements
(`CQ7`, `CB1`, `CB9`, `CD2`, `D2`, `INV10`, `CINV6`, `CINV12`, `HC2`) in
`crates/omnia-doc/src/connectivity.rs`: (1) per-wire spanning-forest bit (`in_tree`) packed in
bit 31 of `WireEntry::comp_idx_and_tree` (keeping `size_of::<WireEntry>() == 32`), O(1) non-tree
wire removal, and tree-BFS replacement promotion (immediate when a single tree removal guarantees
disjoint subtrees, post-exhaustion in general to keep `T_C` acyclic); (2) batched transaction
search (`PendingSplits`) running all unions first inside `Doc` transactions (`begin_tx`..
`finish_tx`/`rollback_tx`) and resolving each affected component with one 2-ended or multi-source
round-robin tree-BFS (reusing warm `MultiSplitScratch` buffers, cleared on `Doc::fork`) and each
multi-label net with one logical re-flood at commit; plus hot-path layout improvements owned by
`connectivity.rs` (flat non-COW `point_visited: Vec<u32>`, cached `LabelEntry::point_id`, bulk
linear compaction for splits moving `>= 25%` of component points, single-pass union-find
`re_flood_net`, hoisted `union_comps` overflow checks, and zero-allocation nearly-sorted
`sort_mostly_sorted_by_key` in `finish_tx`). Updated `assert_invariants` to check the full
spanning-forest invariant on every live component, restored the non-transaction `debug_assert!`
in `remove_part_raw`, and added unit and property tests citing `INV10` and `CINV12` including the
§11.1 two-delete cycle case (`inv10_two_delete_cycle_spanning_forest_promotion`,
`cinv12_two_delete_cycle_doc_apply_undo_redo`, `inv10_cinv12_batched_tx_multi_delete_and_rollback`,
`inv10_cinv12_proptest_batched_transactions_and_cycles`, `sort_mostly_sorted_matches_unstable_sort`).
Addressed independent review on PR #378 (reviewer: Claude Opus 5.5): set status to `needs-human`
pending Orion confirmation (roadmap precedent `context-roadmap.md` line 254 and `AGENTS.md`
Rule 3), root-caused and eliminated the earlier `+17.2%` `cb1_doc_chain_20k_add` regression
(`swap_remove` displaced two high wire ids near the front of `touched_wires`, knocking
`sort_unstable_by_key` off its sorted fast path; fixed by zero-allocation `sort_mostly_sorted_by_key`
plus hoisted `union_comps` checks), reused warm scratch in `disconnected_pieces_multi`, restored
the `remove_part_raw` `debug_assert!`, updated stale `context-plan.md` lines (section 2, `CB1`,
§11.1 heading/body, `CQ7`), and added post-build load settling to `docs/measurements/C5.2/run.sh`.
So far, the drop has been measured only on non-reference hardware — Apple M1 Max (10 cores,
32 GiB RAM, macOS 27.2.1, Battery Power `48%`, settled idle 1-min load `2.93 -> 1.76`, pinned
Rust `1.98.1`; certifies NO budgets, `AGENTS.md` Rule 3) — recorded in `docs/measurements/C5.2.md`
with retained evidence under `docs/measurements/C5.2/local-dev/`: paired 10-pass rotating
campaign (`bash docs/measurements/C5.2/run.sh --dev`, baseline `7af19c31` vs candidate `4c8963f8`)
improved all 12/12 cases at median `Doc::apply` p99, including all four HC2 triggering tails —
`cb1_doc_chain_20k_delete` `0.787708 -> 0.470105 ms` (`-40.3%`), `cq7_wire_only_20k_split`
`0.771834 -> 0.465730 ms` (`-39.7%`), `cb1_doc_label_bridge_delete` `0.359813 -> 0.214188 ms`
(`-40.5%`), `cb1_doc_label_bridge_add` `0.174104 -> 0.150562 ms` (`-13.5%`) — as well as
`cb1_doc_chain_20k_add` (`0.270917 -> 0.268520 ms`, `-0.9%`), `cq7_largest_net_10k_split`
(`-76.7%`), `cq7_large_hub_split_10k` (`-28.2%`), `c52_cycle_20k_nontree_delete`
`0.396708 -> 0.009187 ms` (`-97.7%`), `c52_batch_delete_50_chain_20k` `2.053833 -> 1.461521 ms`
(`-28.8%`; `Circuit::update` `-28.6%`), and `c52_batch_delete_50_cycle_20k`
`0.636771 -> 0.443187 ms` (`-30.4%`). Direct `cargo bench -p omnia-bench --bench connectivity` on
`4c8963f8` vs `9ca5ad1d` improved all 7 cases (`-13.6%` to `-79.7%`, `over_1ms: 0` everywhere).
One-command Orion reference paired campaign ready: `bash docs/measurements/C5.2/run.sh`; Orion
confirmation of the HC2 triggering tails is required to move C5.2 to `done`. Standard checks on
this macOS dev machine (`OMNIA_HEADLESS_CI=1` for workspace tests): `cargo fmt --all --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p omnia-bench
--all-targets --features scene-counts,readback -- -D warnings`, `cargo deny check`,
`python3 scripts/generate-rust-notices.py --verify`, `python3 -m unittest discover -s .github/wiki`
(`35/35`), `cargo xtask parts --check`, release `omnia-doc` connectivity (`20/20`) / `net_delta`
(`10/10`) / `omnia-circuit --test alloc_circuit` (`6/6`), and `OMNIA_HEADLESS_CI=1 cargo test
--workspace --no-fail-fast` passed across every crate and doc-test except the pre-existing macOS
GPUI toast-dismiss test (`omnia-app::shell::tests::utc_toast_unreadable_prefs_launches_with_defaults_and_expires_after_8s`),
left to Windows CI along with window/golden suites. No dependency added; zero `#[allow]`/`#[expect]`
added; Rule-1 scan clean.

2026-12-17 C4.3 done — Added `rails::PowerGraph` (`CD13`, `CD1`, `CINV3`, `CINV10`):
declared/name/structure evidence precedence with a retained witness, regulator input/output
edges, and all source parts per rail without forcing a tree. Ground-kind nets are excluded;
consumer power pins do not imply sources. A PD4/PD8 test-only regulator definition is embedded
through `PlacePart` in `tests/fixtures/regulator.rs`; no starter-library or schema change.
Fixtures cover a single rail, two regulators in series, two sources on one rail, cycle
retention/self-edge refusal, name versus decoupling-bank evidence, and ordinary/ambiguous
non-regulators. A property test rebuilds arbitrary insertion orders and compares rail evidence,
sources and edges mapped by designator. Updated `context-plan.md` CD13 with the snapshot API,
conservative regulator/name conventions and the two-capacitor structure threshold (required
as-built decision/signature documentation beyond the task's implementation files).
Checks on this macOS development machine (non-reference; pinned Rust 1.98.1):
`cargo fmt --all --check`, both standard clippy commands, `cargo deny check`, circuit unit
suite (79/79), the full `cargo test -p omnia-circuit` (unit, integration and doc tests),
wiki tests (35/35), and `git diff --check` pass. `cargo test --workspace`
stops in `omnia-app` after 453 passing tests at
`shell::tests::utc_toast_unreadable_prefs_launches_with_defaults_and_expires_after_8s`:
`toasts().is_empty()` at `shell.rs:2433`; the same test fails in isolation. Logged for the UI
owner; its file is outside C4.3 ownership and was not changed. Remaining workspace suites
are left to CI. No dependency or lint exemption added. Nothing measured; C4.4/HC5 not started.

2026-12-17 C4.3 review follow-up — Addressed the independent review of #376 (`CD13`,
`CINV3`, `CQ12`). Rail scratch arrays now cover the highest live row rather than live net
count, which can be smaller after incremental updates. Stable evidence-rank sorting preserves
`Circuit::net_rows()` CD18 order instead of sorting allocation-history row numbers. Added the
regulator placement + three individual label-update panic regression and a property test
comparing rail order, evidence witnesses, sources and edges after every incremental command
against a full rebuild, with randomly ordered part edits and a canonical final fixture.
Documented the equal-rank witness geometry/id/pin tie-break and the fixture's include-only
context; removed the extra blank line before the original entry. Added open question `CQ12`
for AC/pulse/sense-source rail classification and regulator-input evidence, with current CD13
behaviour as the default; no classification change. Checks on this macOS development machine
(non-reference; pinned Rust 1.98.1): fmt, both standard clippy commands, full
`cargo test -p omnia-circuit` (81 unit tests including 8 rail tests, integration and doc tests),
`cargo deny check`, wiki tests (35/35), and `git diff --check` pass.
`OMNIA_HEADLESS_CI=1 cargo test --workspace` still stops at the same pre-existing
`utc_toast_unreadable_prefs_launches_with_defaults_and_expires_after_8s` failure after 453
passing app tests (`shell.rs:2433`, `toasts().is_empty()`); independent review reproduced it
on plain main. Remaining workspace suites are left to CI. No dependency or lint exemption
added. Nothing measured; C4.4/HC5 not started.

2026-12-18 C2.5 needs-human — Prepared the `HC3` owner run sheet in `docs/measurements/C2.5.md`
and added the `## Circuit context` section with evidence tiers to `docs/agent/omnia-agent.md`
(`C2.5`, `HC3`, `CD9`, `CD10`, `CD14`, `CD16`, `CD18`, `CB11`, `CB12`, `CK7`–`CK15`, `CINV5`,
`CINV7`, `CINV9`, `CINV11`, `CINV13`, `CQ3`, `CQ4`, `CQ6`, `AK1`, `AK5`, `AINV2`, `AINV7`,
`AINV11`, `CTC-mcp-01`). `C2.5.md` covers setup (`omnia mcp --root <DIR>`), the 23-sheet /
77-question inventory (`C2.4`), paired Arm A (A1 read tools only) vs Arm B (`omnia_context`,
`omnia://doc/{doc_id}/context`, and `circuit: {}` edit deltas) protocol with an optional
14-question ~1-hour stratified subset (exact `question_id` strings from `responses.jsonl`),
the `CD10`/`CQ3` client channel-forwarding check across `AK1` revisions, empty owner recording
tables, `C2.4` baseline and `CQ6`/`CB11` B/tok context, and pending owner dispositions for
`HC3` targets, `CQ3`, `CQ4`, and `CQ6`. Documents two repo gaps for the owner without touching
unowned crates: (1) `crates/omnia-circuit/tests/questions/` has `dump_question_responses_jsonl`
but no `.ron` sheet exporter yet; (2) `hb01_edit_set_param_r1` and `hb08_edit_then_undo_noop`
use `Command::SetParam`, which is `planned` on the MCP surface. `omnia-agent.md` documents
`omnia_context`, all view specs, exact `omnia-circuit`/`omnia-cli` budget/hub/cursor/handle
constants, `context_lines_text` channel behavior (clarifying that an empty-`views` request
returns one `summary` view with `lines`), `omnia://doc/{doc_id}/context` (`CacheHints::LIVE`),
spawned-binary transcripts in `crates/omnia-cli/tests/context-transcripts/`, `CD14` edit-delta
tokens (`e1_`/`t1_`/`tc1_`), and evidence tiers distinguishing CI-verified capabilities from
`HC3`-pending model evidence (`planned`). No `HC3` model run was executed or fabricated, no
budget was certified, and `CQ3`/`CQ4`/`CQ6` remain unanswered (`AGENTS.md` Hard Rules 3 & 4).
Checks on macOS (non-reference development machine; pinned `rustc 1.98.1` via `~/.cargo/bin`):
`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`,
`cargo test -p omnia-cli --test contract` (4/4), `cargo test -p omnia-circuit --test invariants`
(3/3, incl. `cinv10_clippy_rejects_all_hash_iteration_paths`), `cargo deny check` (`advisories ok,
bans ok, licenses ok, sources ok`), `python3 -m unittest discover -s .github/wiki` (35/35),
`git diff --check`, and Rule-1 neutral-reference scan (factual hardware/tokenizer references
only) passed; `omnia-agent` (204 lib + 3 `render_svg`), `omnia-cli` (49 bin + 6 `context_mcp` +
4 `contract` + 2 `release_examples` + 2 `sim_mcp`), and `omnia-circuit` (81 lib + 6
`alloc_circuit` + 9 `bindings` + 16 `findings` + 17 `findings_lazy` + 11 `graph` + 4
`incremental` + 5 `questions` + 33 `recognise` + 27 `views` + 4 doc; `invariants` 2/3 under
Homebrew `rustc 1.100.1` due to `build-dir`, 3/3 under pinned `1.98.1`) passed. Full
`cargo test --workspace` and Windows CI checks left to CI. Nothing measured; `HC3` pending.
Independent review follow-up (2026-12-18, 0 blockers, 2 minor): fixed `C2.5.md` §2.2 Gap 2 to
list `add_label` (clarifying `omnia_undo` is only in `hb08_edit_then_undo_noop` and noting
`hb05_edit_add_c2` places by library symbol name over MCP), and added `net:wire:<id>`
(`CircuitKey::Wire`) to `omnia-agent.md`'s typed handles list.

2026-12-18 C4.4 needs-human — Prepared the one-command Orion reference campaign for `HC5`
(`bash docs/measurements/C4.4/run.sh`), archive validator/summarizer
(`docs/measurements/C4.4/summarize.py`), and standalone zero-GPUI runner under
`docs/measurements/C4.4/runner/` (`Cargo.toml`, `Cargo.lock`, `main.rs`, keeping all workspace
crates untouched). `run.sh` enforces strict Orion preflight (`i5-7300U`, DMI `20HES0Y906`, AC
online, `performance` governor on every online CPU, clean checkout with `--untracked-files=all`)
before creating any `attempt-*` directory, stages `rust-toolchain.toml`, `runner/Cargo.lock`,
`generate.rs`, `sheets.rs` (`hb01`–`hb20`), and `regulator.rs` in `/tmp` with SHA-256 verification
and builds one uninstrumented `--release --locked` binary, freezes the 260-invocation 10-pass
rotating schedule across 26 timed cases (`CB1` standard `<= 0.2 ms` and `HC2` bulk `<= 3.0 ms`
with recognition active across `Parts10k`, `20k`-chain, `5k`-bridge, `Modelled10k`, and
`connected_roles_10k` with additive `circuit_ns`/`rec_ns` breakdown; `CB8` incremental rematch
`<= 1.0 ms` on `recognition_sheet_10k` — `10,000` parts, `5,000` structures, `0` truncated —
plus recorded `Recognition::build`, `Channels::build`, and `PowerGraph::build`), runs post-timing
`c4_rec10k_counts` and `c4_eval_audit` (`hb01`–`hb20` + `reg01`–`reg07`), checks binary SHA-256
and `HEAD` preservation, and runs post-timing `cargo test --release --locked --offline -p
omnia-circuit` (`recognise`, `channels`, `rails`, `alloc_circuit`, full crate). `summarize.py`
validates Orion provenance, rejects duplicate archive members (`3` positive + `8` negative
self-test checks), computes deterministic TP/FP/FN precision/recall against independent schematic
ground truth, and prints explicit `CQ12` evidence rows. Recorded NON-CERTIFYING Apple M1 Max
(`macOS 27.2.1`, `32 GiB`, discharging battery `35%`, `DEV_MODE=1`, pinned `rustc 1.98.1`,
`HEAD=98d108a4`) results and replayable `raw.tar.gz` in `docs/measurements/C4.4.md` and
`docs/measurements/C4.4/local-dev/`: `cb8_rematch_one_part_rec10k_apply` `0.047542 ms` p50 /
`0.152083 ms` p99 (`0.079625..6.936042`), `undo` `0.047834 ms` p50 / `0.093666 ms` p99
(`0.080000..1.597959`) vs `<= 1.0 ms`; `cb8_full_pass_rec10k` `2.304353 ms` p50 / `3.167645 ms`
p99; `cb8_channels_build_rec10k` `14.737562 ms` p50 / `27.236896 ms` p99;
`cb8_power_graph_build_rec10k` `1.307187 ms` p50 / `1.501896 ms` p99; across all 21 `CB1` cases,
`rec_p99_ms` is `0.000146–0.053979 ms`. Four `CB1` cases exceeded target on battery dev due to
`circuit_p99_ms` (not recognition): discharging-battery tail spikes on `cb1_doc_10k_move_100`
(`6.491250 ms`, `rec 0.020126 ms`) and `cb1_doc_10k_move_100_connected` (`9.469895 ms`, `rec
0.053979 ms`), plus carried-over `C3.3` items `cb1_modelled_10k_tier1_toggle` (`3.261646 ms`,
`rec 0.004000 ms`) and `cb1_move_100_mixed_10k_undo` (`2.603937 ms`, `rec 0.006292 ms`).
Precision/recall on `hb01`–`hb20` + `reg01`–`reg07` (`truncated_total=0`): overall patterns
TP=41 FP=5 FN=7 (P=`0.8913`, R=`0.8542`), channels TP=2 FP=1 FN=1 (P=`0.6667`, R=`0.6667`),
regulators TP=5 FP=0 FN=0 (P=`1.0000`, R=`1.0000`). All 7 FN stem from the 2-passive-pin rule on
loaded/ladder RC/LC nodes (`hb02`, `hb03`, `hb07`); the 5 FP are `hb02` `divider` (enabled by
`V1.+` `PinRole::Power` under `CQ12`), `hb06`/`hb11` `pull_down` load-vs-pull-down ambiguity, and
`hb16` dual-output `opamp_follower`. Concrete `CQ12` evidence (`hb01`/`hb02`/`hb03`/`hb04`/`hb12`,
`reg06`, `reg07`) recorded for owner disposition at `HC5`; default `CD13` kept unchanged.
Post-timing `omnia-circuit` release checks passed `271/271` (`recognise` 33, `channels` 8,
`rails` 8, `alloc_circuit` 6, full crate 216 passed / 1 ignored). Checks run locally:
`bash docs/measurements/C4.4/run.sh --dev`, `summarize.py` byte-identical replay (`python3 -I -O`),
`bash -n`, `py_compile`, `summarize.py --self-test`, `cargo fmt --all --check`, both standard
clippy commands, `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35/35`),
`git diff --check`, and Rule-1 scan (clean; factual hardware names only). Debug
`cargo test -p omnia-circuit` passed `216/216` (`1` ignored) on rerun (`--no-fail-fast`); one
initial run hit a pre-existing seed-dependent panic in
`crates/omnia-circuit/tests/findings_lazy.rs:1170` (`parts[part % parts.len()]` after `Op::Undo`
empties `parts`; unowned file left untouched, generated `.proptest-regressions` removed). Full
workspace test suite left to CI (known pre-existing macOS toast failure logged in C4.3/C5.2). Orion reference run:
`bash docs/measurements/C4.4/run.sh`. No dependency or `#[allow]`/`#[expect]` added. `HC5`
pending Orion run (`AGENTS.md` Rules 3 & 4).
Review follow-up (2026-12-18): updated `summarize.py` to include `hb04_opamp_inverting`'s heuristic
`VIN` rail (excluding declared `VCC`/`VEE`) in `CQ12 evidence rows:`, flag paired `CB1-standard`
`apply_p99_ms >= 1.0 ms` as `OVER_APPLY` (without checking `CB1-bulk`/`CB8`), emit a
`BUDGET_CHECK:` summary line (`OVER_TARGET`, `19/23` budgeted cases, `8/9` `CB1-standard` paired
`apply_p99 < 1.0 ms`), and cover both in `--self-test` (`4` positive + `8` negative checks);
replayed frozen `local-dev/raw.tar.gz` into `local-dev/summary.txt` and updated `C4.4.md` §§3,
3.2, 5, and 6 (noting `cb1_doc_chain_20k_add` paired `Doc::apply` `1.647 ms` battery spike).

2026-12-18 C3.3 needs-human — Recorded the Orion reference campaign at clean `main` `98d108a4`
(`docs/measurements/C3.3/orion-2026-12-18/`, Intel Core i5-7300U, Arch Linux 7.2.7-arch1-1, AC
Mains, `performance` governor on `cpu0`–`cpu3`, `rustc 1.98.1`, launched over Tailscale SSH with
owner permission and user apps closed; `RC13` PII fields scrubbed from snapshots/logs with
byte-identical timing CSVs and `summarize.py` output). Verdict: `OVER_BUDGET` (`19/25` budgeted
cases within threshold). All four `CB7` Tier-2 full-recompute cases pass (`1.126–3.808 ms <= 10.0 ms`,
cached `24 ns`), all local single-wire and `connected_roles_10k` `CB1` edits pass
(`0.000777–0.015038 ms`), and all post-timing release checks pass (`alloc_circuit` 6/6, `findings`
16/16, `findings_lazy` 17/17, full `omnia-circuit` 216 passed / 0 failed / 1 existing ignored).
Six `CB1` cases exceed threshold on Orion: `cb1_modelled_10k_tier1_toggle` (`1.741 ms` vs `0.2 ms`),
`cb1_move_100_mixed_10k_undo` (`1.784 ms` vs `0.2 ms`), and four `Parts10k` 100-part bulk moves
(`3.034–3.565 ms` vs `3.0 ms`). Status stays `needs-human` pending owner `HC4` disposition; no
budgets or checks weakened.

2026-12-18 C5.2 needs-human — Recorded the Orion paired reference campaign at clean `main`
`98d108a4` vs pre-C5.2 `main` `7af19c31` (`docs/measurements/C5.2/orion-2026-12-18/`, same Orion
hardware/OS/AC/`performance` setup and remote-SSH/`RC13` archive hygiene as above; note
`LOAD_SETTLE=NOT_SETTLED_AFTER_120S start=4.80 end=1.57 threshold=1.0`). All four triggering `HC2`
split tails dropped on Orion: `cb1_doc_chain_20k_delete` `2.314 -> 1.618 ms` (`-30.1%`),
`cq7_wire_only_20k_split` `2.010 -> 1.382 ms` (`-31.3%`), `cb1_doc_label_bridge_delete`
`1.275 -> 0.888 ms` (`-30.4%`, now `< 1 ms`), and `cb1_doc_label_bridge_add` `0.902 -> 0.769 ms`
(`-14.7%`). `cb1_doc_chain_20k_add` improved `-4.8%` (`0.777 -> 0.740 ms`, worst pass `0.786 ms`),
`c52_cycle_20k_nontree_delete` dropped `-96.1%` (`1.021 -> 0.040 ms`), and post-timing release
checks passed (`connectivity` 20/20, `net_delta` 10/10, `alloc_circuit` 6/6). Status stays
`needs-human` awaiting owner confirmation of the Orion run and `LOAD_SETTLE` note.

2026-12-27 fix `CINV2` tier 2 property test (C3.2) — `cinv2_tier2_incremental_update_equals_rebuild`
could undo its own fixture's placements, then divide by zero choosing a part to label or move. It
failed at random in CI (seen on PR #403). `Label` and `Move` now do nothing on an empty sheet, as
`DeleteLabel` already did with no labels. Ranges, case count and assertions are unchanged. Added
`cinv2_edits_after_undo_empties_the_sheet`, which panics without the guard. Test only; nothing
measured.

2027-01-02 C5.1 done — implemented chunked copy-on-write circuit snapshots in
`crates/omnia-circuit/src/snapshot.rs` (exported from `crates/omnia-circuit/src/lib.rs`) per
`context-plan.md` section 11.3, with the `CINV6` allocation proof in
`crates/omnia-circuit/tests/alloc_snapshot.rs` and updated `context-plan.md` sections 11.3 and 12.
Every circuit column (parts, pins, labels, nets, CSR slices, Tier 0/1 findings) is held in fixed
`SNAPSHOT_CHUNK_ROWS = 4_096`-row `Arc<[T]>` chunks (`ChunkedColumn<T>`, with `ChunkedSlice` for
ranges straddling chunk boundaries). `SnapshotPublisher` publishes lazily from `&Circuit` on the
first read after `(lineage, revision, build_id)` moves, pointer-sharing clean chunks via
`Arc::clone` and replacing only dirty chunks; `SnapshotStore` and `SnapshotReader` pair a live
`Circuit` on the writer side with `Send + Sync` readers on other threads under strict lock order
(`publisher -> live.read()` on slow path only, writer acquires only `live.write()`). Publication
never happens inside `Doc::apply` or `SnapshotStore::update`, so `CINV6` warm zero-allocation
holds for updates, same-revision `snapshot()`, and `latest()`. Every handle-returning query echoes
the snapshot's revision. Verified locally on macOS (pinned `rustc 1.98.1`, certifies nothing):
`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`,
`cargo test -p omnia-circuit` (`224` passed / `1` existing ignored, including `7` unit/concurrency/
`CINV2`/`CINV3` tests in `snapshot.rs`, `2/2` `CINV6` tests in `alloc_snapshot.rs`, and `6/6` in
`alloc_circuit.rs`), `cargo test -p omnia-circuit --doc` (`4/4`), `cargo deny check`,
`python3 -m unittest discover -s .github/wiki` (`35/35`), and `git diff --check`. Full workspace
test suite left to CI. Zero new dependencies, zero `#[allow]`/`#[expect]`, zero `HashMap`/`HashSet`
(`CINV1`, `CINV10`), Rule-1 scan clean.
Review follow-up (2027-01-02, reviewer `gpt-6.2-sol` on PR #435): removed `SnapshotStore::update_preview`
so preview-fork lineage preservation cannot pass `check_fresh` against a live document; made
`with_circuit` test-only so public callers cannot re-enter `SnapshotStore` locks, and propagated
lock poison instead of `into_inner()`; changed `ChunkedColumn::slice` bounds check to a release
`assert!` with `#[should_panic]` tests; added per-test negative control and paired
`Doc::apply + SnapshotStore::update == Doc::apply + Circuit::update` zero-overhead check in
`alloc_snapshot.rs`; strengthened `CINV2` (every intermediate revision + `Move`/`SetValue` + lazy
skips) and `CINV3` (shuffled-insertion proptest over remapped keys, CD18 member order, ground
evidence, and finding handles); updated `context-plan.md` §11.3/§12 (`SnapshotPublisher::reset`
contract) and `C5.1`'s `Owns` line. Re-verified locally with `9/9` `snapshot` tests, `2/2`
`alloc_snapshot` tests, `4/4` doc-tests, `fmt`, both `clippy` commands, `cargo deny check`, wiki
`35/35`, and `git diff --check`.
Round-2 review follow-up (2027-01-02, reviewer `gpt-6.2-sol` on PR #435): added `pub(crate)
source_lineage: DocLineage` on `Circuit` (`graph.rs`, `update.rs`) so snapshots published through
any entry point (`from_circuit`, `SnapshotPublisher::publish`, `SnapshotStore::new`/`replace`)
carry the actual lineage of the `Doc` that produced the state (rejecting `live` and matching
`fork` for preview-derived circuits under `CD18`); added `part_body` to `CINV2`/`CINV3` and
ordered `nets_by_name` to `CINV3`; split `latest` into a leaf `RwLock` + `published_gen` atomic
so `latest()` never blocks behind a writer or slow-path `snapshot()`, and tightened `snapshot()`
poison docs. Added regression tests `preview_derived_circuit_snapshot_rejects_live_doc_and_matches_fork`
and `latest_never_blocks_while_slow_snapshot_waits_for_writer`. Re-verified locally with `11/11`
`snapshot` tests, `2/2` `alloc_snapshot` tests, `6/6` `alloc_circuit` tests, `4/4` doc-tests,
`fmt`, both `clippy` commands, `cargo deny check`, wiki `35/35`, and `git diff --check`.
Round-3 review follow-up (2027-01-02, reviewer `gpt-6.2-sol` on PR #435): added candidate-name
`nets_by_name` assertions to `CINV2` (`assert_snapshot_equals_circuit` and
`assert_snapshot_semantically_equals_rebuild`), expanded `CINV3` `nets_by_name` checks to cover
both sides' display and candidate names including remapped `N(wire:<id>)` wire-island names, and
moved the `latest()` non-blocking probe onto its own thread with `recv_timeout` releasing
`write_guard` before asserting. Re-verified locally with `11/11` `snapshot` tests, `2/2`
`alloc_snapshot`, `fmt`, workspace `clippy`, `omnia-bench` `clippy`, wiki `35/35`, and
`git diff --check`.
