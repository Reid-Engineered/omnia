# Omnia Agent Surface Changelog

Schema version (`AK7`): **`omnia.agent/1`**. Adding an optional field or a new operation is a
minor change; removing or changing an existing field or operation is a major change and requires
a new schema version string.

## `omnia.agent/1` — Milestone C2 (agent context surface)

- **2026-12-15 (`C2.2`):** Added the optional `circuit: {format?, budget?}` request field to
  `preview` and `apply` and the optional `circuit` result field carrying the frozen `since` view
  for exactly that edit (`CD14`, `AINV2`, `AINV7`, `CINV7`, `CINV11`). `crates/omnia-agent` now
  renders the delta on a lineage-preserving preview circuit update and freezes it per session
  with opaque edit-delta page, text-handle and text-page cursors, shared result identity between
  preview and matching apply, AK5 idempotency-cache protection, and 256-result retention;
  `crates/omnia-circuit` adds the doc-free structured `since` renderer and preview-fork update
  helper. Updated the committed `preview`/`apply`/`request`/`response` JSON Schemas and the
  contract; `validate` and `apply_job` schemas remain unchanged without `circuit`.
- **2026-12-15 (`C2.2` review follow-up):** `context` enforces its effective budget on frozen
  pages (`CINV11`), resolves frozen cursors and text handles inside composite requests with
  `CK10` shares and run-alone elisions, and accepts `tc1_` text cursors as top-level cursor views
  (an optional addition). Malformed frozen tokens are `schema_violation`, and a `doc_id` the
  session never opened is `document_not_found`. `preview` and `apply` reserve the same envelope,
  so their `circuit` bytes match without a shared cache (`AINV2`). No schema files change.

## `omnia.agent/1` — Milestone A2 (planner-backed tools and parity)

- **2026-11-30 (`A2.3`):** Added optional `with_wires: bool` (default `false` per `WQ4`) to the
  `delete` edit operation (`EditOp::Delete`), mapping directly to `Command::Delete { with_wires }`
  (`WD10`) in `crates/omnia-agent/src/ops.rs`, bound into `preview_id`, and verified
  `TC-del-01`–`TC-del-03` parity (including junction wire merges, `INV4`/`INV10` undo id
  restoration, and `AINV4` refusals) in both Envelope and Arguments forms. Updated the committed
  `validate`, `preview`, `apply`, and `request` JSON Schemas and the `tools/list` MCP transcript
  fixture.
- **2026-11-30 (`A2.4`):** Added read-only SVG rendering operation `render_svg`
  (`omnia_render_svg {doc_id, area?, theme}`) in `crates/omnia-agent/src/render.rs` using
  `SymbolArt::write_svg`, wires, junctions, XML-escaped/XML-1.0-sanitized labels, and `omnia-theme`
  colour tokens only (`INV6`, `K5`–`K8`). Added 3 committed JSON Schema 2020-12 files under
  `crates/omnia-agent/schema/` (56 total), golden SVG fixtures in both themes, an automated
  colour-literal scan test, and updated the contract and exact MCP transcripts.
- **2026-11-30 (`A2.2`):** Added optional `invert_follow: bool` (default `false`) to `move` and
  `reorient` edit operations, building `FollowPolicy` from the session's `WiringPrefs` (`WK10`,
  `WK3`) in `crates/omnia-agent/src/ops.rs`, and verified `TC-move-01`–`TC-move-05` parity and
  typed `follow_no_route` blocker round-trips without mutating live documents (`AINV4`). Updated
  the committed `validate`, `preview`, `apply`, and `request` JSON Schemas and the `tools/list`
  MCP transcript fixture.
- **2026-11-30 (`A2.1`):** Added read-only planner query operations `route` (`omnia_route`),
  `snap` (`omnia_snap`), and `hit` (`omnia_hit`) in `crates/omnia-agent/src/plan_tools.rs`
  backing `omnia_doc::route::route`, `omnia_doc::snap`, and `omnia_doc::hit_test` (`WD4`, `WD5`,
  `WINV10`). Added 9 committed JSON Schema 2020-12 files under `crates/omnia-agent/schema/`
  (53 total) and updated the contract and exact MCP transcripts.

## `omnia.agent/1` — Milestone A1 (headless read, preview, apply, undo, open, save)

- **2026-11-25 (`A1.9`):** Published the agent contract ([omnia-agent.md](omnia-agent.md)),
  verification evidence register ([evidence.md](evidence.md)), and this changelog
  ([CHANGES.md](CHANGES.md)). Added automated contract-vs-catalog drift verification in
  `crates/omnia-cli/tests/contract.rs` checking all 14 operations/tools, 7 edit operations,
  33 error codes, counts, units, limits, committed schemas, transcript fixture references, and
  evidence links.
- **2026-11-25 (`A1.8`):** Added `omnia mcp [--root DIR]...` over newline-delimited stdio in
  `crates/omnia-cli/src/mcp.rs` with dual-era support (`2026-07-28` stateless; `2025-11-25` and
  `2025-06-18` handshake), one-era-per-process selection, `tools/list`, `tools/call` with
  `structuredContent` and strict raw-argument decoding, all A1 `omnia://` resources (including
  `omnia://schema/symbols` and `omnia://schema/symbol`), subscriptions, logging, all three static
  prompts, and 6 exact CI transcript fixture pairs under `crates/omnia-cli/tests/transcripts/`.
  Tasks are never advertised (`AQ15`).
- **2026-11-23 (`A1.7`):** Added `crates/omnia-cli` (binary `omnia`) with `capabilities`,
  `schema [NAME]`, `call [--root DIR]... [--] REQUEST`, `serve [--root DIR]...`, and `help`,
  sharing one response encoding with `AgentService` (`AD1`). Added `omnia-cli` to the `INV12` /
  `AINV8` GPUI-independence check in `xtask/src/main.rs`.
- **2026-11-23 (`A1.6`):** Added root-jailed file access (`files.rs`, `AINV12`), staged atomic
  saves, RON v2 `open`/`save`/`close`, tier approval policy (`AD7`, `AQ4`), and FxHash effect
  digests (`approval.rs`, `AINV9`, `AQ10`).
- **2026-11-22 (`A1.5`):** Added `AgentService`, `DocHost` / `HeadlessHost`, 1:1 operation-to-
  `Command` mapping (`ops.rs`, `AD2`), fork preview with `preview_id` (`preview.rs`, `AD3`),
  dirty-bounded diff (`diff.rs`), optimistic revision checking (`AD4`, `AINV6`), per-session
  idempotency cache and `request_status` (`AK5`, `AINV7`), and revision-checked `undo`/`redo`.
- **2026-11-22 (`A1.4`):** Added deterministic read projections (`read.rs`): summary, keyset-
  paged items (`AK4`), `envelope`/`within`/`touching` queries, canonical net grouping (`AD8`),
  and `SymbolInfo` catalog reads (`AINV5`).
- **2026-11-21 (`A1.3`):** Created `crates/omnia-agent` with `omnia.agent/1` DTOs, strict
  schema-backed request/response decoders for both envelope and MCP argument forms, 33 structured
  error codes with exhaustive `CommandError` mapping (`AINV10`), capability catalog dispatch
  table (`Catalog::current()`, `AINV11`), and 44 committed JSON Schema 2020-12 files under
  `crates/omnia-agent/schema/`.
- **2026-11-20 (`A1.2`):** Added `SymbolLibrary::place_command` in `crates/omnia-symbols/src/lib.rs`
  (`AD11`).
- **2026-11-20 (`A1.1`):** Added `Doc::fork()` in `crates/omnia-doc/src/doc.rs` (`AD3`) and
  recorded a non-reference Windows development baseline in `docs/measurements/A1.1.md`.
- **2026-11-20 (`A0.2`, `HA1`, `AQ15`):** Ratified `AD1`–`AD14`, pinned `AK1` to `2026-07-28`,
  `2025-11-25` and `2025-06-18`, and settled `AQ1`–`AQ15`.
