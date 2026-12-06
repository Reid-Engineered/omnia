# Omnia Agent Simulation Tools (`S4.1`, `omnia.agent/1`)

This document specifies the four simulation operations added to `omnia-agent` and exposed
automatically over `omnia call`, `omnia serve` (JSON-lines), and `omnia mcp` (MCP stdio):
`sim_erc`, `sim_run`, `sim_results`, and `sim_measure` (`sim-plan.md` `SD8`, `SD14`, `SQ10`,
`XD8`). See [omnia-agent.md](omnia-agent.md) for the full agent contract and
`crates/omnia-agent/schema/sim_*.json` for the authoritative JSON Schemas (`AINV11`).

## Operations and policy (`AD7`, `SD14`)

All four operations are document-scoped (successful responses carry `doc_id` and `revision`) and
never mutate any schematic document (`AINV3`, `JobOutcome::ReadOnly`).

| Operation | MCP tool | Tier (`AD7`) | Annotations | Summary |
| --- | --- | --- | --- | --- |
| `sim_erc` | `omnia_sim_erc` | `0` | read-only, idempotent | Run document ERC for Run preflight (`SD8`). |
| `sim_run` | `omnia_sim_run` | `0` (+ bounded worker) | read-only | Preflight ERC + probes + lowering, then enqueue an `A3` cancellable simulation job on `ngspice` or `risc` (`SD14`, `SQ10`). |
| `sim_results` | `omnia_sim_results` | `0` | read-only, idempotent | Read a paged/decimated waveform slice or operating-point table for a completed `sim_run_id`. |
| `sim_measure` | `omnia_sim_measure` | `0` | read-only, idempotent | Compute deterministic measurements on a completed run's probed signal. |

**Bounded worker execution (`AD7`, `SD14`):** `sim_run` with `engine: "ngspice"` (the `SQ10`
default) spawns the isolated `omnia-ngspice-worker` subprocess loading a replaceable `libngspice`
shared library under `SK11`/`SK12` resource limits (at most `65,535` nodes, `65,535` devices,
`64` probes, `2,000,000` samples / `32 MiB` per trace, `128 MiB` per run). `engine: "risc"`
runs the pinned `risc-c` solver in-process with no external shared library. Neither engine
mutates any document or file.

**Circuit views stay with `omnia_context` (`XD8`):** `sim_erc` reports electrical rules checks
for Run preflight only; net/pin/finding circuit context views remain the responsibility of
`omnia_context`. Parameter edits use the existing preview/apply edit path, not `sim_*` tools.

## Numeric encoding and identities (`AD8`, `AD12`, `SD14`, `XD4`, `XD8`)

- Schematic geometry and all non-simulation operations retain strict `AD8`/`AD12` integer-only
  JSON parsing (nanometre integers; floats refused with `invalid_request`).
- Exclusively for `sim_*` payloads (`sim_erc`, `sim_run`, `sim_results`, `sim_measure`), finite
  IEEE-754 JSON numbers (`FiniteNum`) are accepted and emitted:
  - `NaN`, `Infinity`, `-Infinity`, and non-finite numeric overflow (such as `1e400`) are
    rejected with `invalid_request`; string values like `"NaN"` fail schema validation with
    `schema_violation`.
  - `-0.0` is normalised to `0.0`.
  - Numbers serialize in shortest round-trip decimal form and parse with exact IEEE-754 decimal
    round-trip (`float_roundtrip`), preserving `AINV5` byte-identical canonical JSON.
- Nets are identified by net name or canonical `NetKey`, and parts by `PartRef` (`part:<n>`).
  Raw `NetId`s and solver `NodeId`s never appear on the wire (`XD4`).

## Tool reference

### `sim_erc` (`omnia_sim_erc`)

Runs `omnia_sim::run_erc` against the open document's current `omnia_circuit::Circuit::bindings`.

**Params:** `{ "doc_id": "d1" }`

**Result:**
```json
{
  "diagnostics": [
    {
      "severity": "error",
      "code": "ERC001",
      "parts": [],
      "message": "No reference ground net found.",
      "hint": "Place a Ground symbol or label a net \"0\"."
    }
  ],
  "blocks_run": true
}
```
Codes cover `ERC001`–`ERC006` and `ERC008`–`ERC010` (`ERC007` is retired per `XD2`). Optional
fields (`pin`, `nets`, `probe`, `requested_net`, `hint`) are omitted when empty/absent.

### `sim_run` (`omnia_sim_run`)

Runs full Run preflight synchronously (document ERC, request probe validation including `ERC005`,
analysis validation, `CircuitIr::lower`, and `ngspice` path discovery when `engine == "ngspice"`).
If preflight fails, no job is created and no solver is started. Otherwise, an `A3` cancellable
job is enqueued and its initial `JobState` is returned (`job_id` is the `sim_run_id`).

**Params:**
- `doc_id`: open document id (`d<n>`).
- `engine` *(optional, default `"ngspice"`, `SQ10`)*: `"ngspice"` or `"risc"`.
- `analysis`: tagged by `"kind"`:
  - `{ "kind": "op" }`
  - `{ "kind": "tran", "step_s": <num>, "stop_s": <num>, "start_s"?: <num>, "max_step_s"?: <num>, "uic"?: <bool> }`
  - `{ "kind": "ac", "sweep": "dec" | "oct" | "lin", "points": <u32>, "f_start_hz": <num>, "f_stop_hz": <num> }`
  - `{ "kind": "dc", "source": "part:<n>", "start": <num>, "stop": <num>, "step": <num> }`
- `probes` *(optional, default `[]`)*: array of tagged probes (at most `64`):
  - `{ "kind": "net_voltage", "name": "out", "net": "OUT" }`
  - `{ "kind": "net_key_voltage", "name": "out", "net": { "kind": "pin", "part": "part:0", "pin": 1 } }`
  - `{ "kind": "diff_voltage", "name": "vdiff", "pos": "IN+", "neg": "IN-" }`
  - `{ "kind": "branch_current", "name": "iv1", "part": "part:0" }`

**Progress & cancellation (`A3`, `SK11`):**
- Subscribe to `omnia://jobs/{job_id}` (handshake `resources/subscribe` or stateless
  `subscriptions/listen`) or inspect with `omnia_job_status`.
- Progress reports `{ "completed": 0..=100, "total": 100, "unit": "percent", "message": "queued" | "starting" | "running" | "completed" }`.
- Engine startup runs off the dispatch thread (`starting` -> `running`) so a slow worker
  handshake never stalls MCP or JSON-lines dispatch.
- Call `omnia_job_cancel { "job_id": "j1" }` to cancel cooperatively at any phase (`queued`,
  `starting`, or `running`). Dropping or cancelling the job immediately signals cancellation
  without blocking dispatch: `ngspice` worker handles are cancelled and reaped synchronously
  (or upon arrival if startup was still in flight, `SINV5`), while in-flight `RIS-C` handles
  are cancelled immediately and detached for cleanup if still running a synchronous sweep.
  Closing the document or ending the session cancels active runs by system and releases stored
  results.

### `sim_results` (`omnia_sim_results`)

Reads a completed simulation run's results (requires job phase `succeeded`; otherwise returns
retryable `sim_not_ready`).

**Params:**
- `doc_id`: open document id.
- `sim_run_id`: job id returned by `sim_run` (`j<n>`).
- `signal` *(optional)*: probed signal name. For `operating_point` runs, omitting `signal`
  returns the sorted `operating_point` table `[{ "signal": ..., "value": ... }]`. For `dc`,
  `transient`, and `ac`, omitting `signal` selects the first sorted signal.
- `cursor` *(optional)*: canonical non-negative decimal offset (`"0"`, `"500"`, ...).
- `limit` *(optional, default `500`, max `5000`, `AK4`)*: maximum rows/samples per page.
- `stride` *(optional, default `1`, min `1`)*: deterministic decimation stride for waveform slices.

**Result:** `{ sim_run_id, engine, kind, signals, signal?, operating_point?, samples?, ac_samples?, total, next_cursor? }`.

### `sim_measure` (`omnia_sim_measure`)

Computes deterministic measurements on a probed signal of a completed run (`SD14`, `SK5`).

**Params:**
- `doc_id`, `sim_run_id`, `signal`
- `measures`: array of `"vpp"`, `"vrms"`, `"vavg"`, `"vmin"`, `"vmax"`, `"freq"`, `"duty"`,
  `"rise_time"`, `"fall_time"`, `"bandwidth_3db"`, `"phase_margin"`.
- `t_start`, `t_stop` *(optional finite numbers)*: inclusive x-axis window (`t_start <= t_stop`):
  - **Transient traces (`transient`):** seconds (`s`).
  - **DC sweeps (`dc`):** swept-source units (volts or amperes of the swept source).
  - **AC sweeps (`ac`):** frequency in hertz (`Hz`).

**Result:** `{ sim_run_id, signal, measures: [{ name, value? }, ...] }`. Measures that are
undefined for the trace kind or window omit `"value"` (never `null`, per `mcp-plan.md` §9.1):
- **Transient traces (`transient`):** `vpp`, `vrms`, `vavg`, `vmin`, `vmax`, `freq`, `duty`,
  `rise_time`, `fall_time` are supported; `bandwidth_3db` and `phase_margin` are omitted.
- **DC sweeps (`dc`) and operating points (`operating_point`):** y-axis/sweep measures (`vpp`,
  `vrms`, `vavg`, `vmin`, `vmax`) are supported; temporal measures (`freq`, `duty`, `rise_time`,
  `fall_time`) and AC measures (`bandwidth_3db`, `phase_margin`) are omitted (undefined).
- **AC sweeps (`ac`):** `bandwidth_3db` and `phase_margin` are supported; real-trace measures
  are omitted.

## Simulation error codes (`SD13`, `SD14`)

| Code | Retryable | Details | Meaning |
| --- | --- | --- | --- |
| `sim_erc_failed` | `false` | `{diagnostics}` | Document ERC or probe validation blocked `sim_run`. |
| `sim_engine_unavailable` | `false` | `{engine}` | `omnia-ngspice-worker` or `libngspice` could not be found. |
| `sim_not_ready` | `true` | `{sim_run_id, state}` | `sim_results` or `sim_measure` called before `succeeded`. |
| `sim_signal_not_found` | `false` | `{sim_run_id}` | Named signal is absent from the run's traces. |
| `sim_failed` | `false` | `{kind, parts, nets}` | Solver convergence, lowering, analysis, worker crash, or `SK7` cap failure. |

## Environment variables for `ngspice`

- `OMNIA_NGSPICE_WORKER`: explicit path to the `omnia-ngspice-worker` binary (otherwise searched
  next to the `omnia` executable and its parent directory).
- `OMNIA_NGSPICE_LIB` or `NGSPICE_LIB`: explicit path to `libngspice` (`libngspice-0.dll`,
  `libngspice.so`, or `libngspice.dylib`; otherwise searched adjacent to the worker or executable).
- `OMNIA_NGSPICE_REQUIRED=1`: causes simulation integration tests to fail rather than skip
  `ngspice` parity checks when `libngspice` is missing (always enabled in CI).
