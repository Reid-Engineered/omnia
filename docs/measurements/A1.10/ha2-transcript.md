# HA2 Owner MCP Walkthrough Transcript (2026-11-30)

- **Date:** 2026-11-30
- **Binary:** `omnia-cli` built `--release` from `44aa0d0` (PR #181 + `origin/main` including PR #182), run over stdio as `omnia mcp --root <throwaway-dir>`
- **Client:** external MCP client over stdio (MCP tools only; no shell commands)
- **Outcome:** **Accepted by owner (2026-11-30)**

## Safe edit loop (`mcp-plan.md` section 13)

1. **Capabilities (`omnia_capabilities`):** Server reported schema `omnia.agent/1`, integer nanometre coordinates, `2.54 mm` grid (`2,540,000 nm`) and `1.27 mm` pin lattice (`1,270,000 nm`). An initial guess at a symbol name (`resistor`) was refused with `unknown_symbol` and pointed the client to the `omnia://symbols` resource; reading `omnia://symbols` resolved the built-in names `Resistor-IEEE-Standard` and `Ground-COM-General`.
2. **New and inspect (`omnia_new`, `omnia_inspect`):** `omnia_new` returned `doc_id: d1` at `revision: 0`. `omnia_inspect` returned 0 parts, 0 wires and 0 labels.
3. **Preview (`omnia_preview`):** Placed one resistor, one ground, one wire and one net label. The server returned `preview_id: pv-7590b4ea6942305f` with predicted ids and geometry:
   - `part:0` (`R1`, `10k`) at `(25.4, 25.4) mm`; pin 1 at `(20.32, 25.4) mm`, pin 2 at `(30.48, 25.4) mm`
   - `part:1` (`GND1`) at `(50.8, 25.4) mm`; pin 1 at origin `(50.8, 25.4) mm`
   - `wire:0` from `(30.48, 25.4) mm` (R1 pin 2) to `(50.8, 25.4) mm` (GND1 pin 1)
   - `label:0` (`VIN`) at `(20.32, 25.4) mm` (on R1 pin 1)
4. **Apply (`omnia_apply`):** Submitted `preview_id: pv-7590b4ea6942305f`, `expected_revision: 0`, `idempotency_key: ha2-test-apply-001`, and the `operations` list. Document advanced to `revision: 1`, and the returned `added` list matched the preview prediction exactly.
5. **Nets (`omnia_nets`):** Reported two nets:
   - `R1` pin 0 carrying net label `VIN`
   - `R1` pin 1 joined to `GND1` pin 0 through `wire:0`
6. **Save, reopen and inspect (`omnia_save`, `omnia_open`, `omnia_inspect`):**
   - `omnia_save` wrote `ha2-test.omnia` inside the configured `--root` at `revision: 1` (RON `version: 3`, 1,682 bytes; path echoed with canonicalised lowercase directory segment on the host OS).
   - `omnia_open` loaded the saved file as `doc_id: d2` at `revision: 1`.
   - `omnia_inspect` on `d2` returned 2 parts, 1 wire and 1 label with ids, positions, values and nets matching `d1`.

## Owner observations

- `omnia_apply` requires the `operations` list alongside `preview_id`.
- `omnia_save` echoed the path with canonicalised casing on the host filesystem.
- Both `d1` and `d2` remained open in the session without calling `omnia_close`.
- `omnia_render_svg` (step 6 of section 13) is deferred to A2 as specified.
