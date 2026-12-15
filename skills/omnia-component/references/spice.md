# SPICE binding

Use a self-contained, text-based file up to 2 MiB. Confirm the device, variant, temperature assumptions and model provenance. Include only the selected definition, needed local dependencies and required attribution. The helper packages the entire supplied file. Check permission for the intended use and distribution. If rights are unclear, provide a schematic-only part and link to the model source. Do not run downloaded installers or decks. Reject encrypted content, shell commands, control blocks and external includes.

Add these fields to the JSON record for the selected model. This example shows field shapes only.

```json
{
  "simulation": "subckt",
  "entry": "AMP",
  "terminals": ["in+", "in-", "v+", "v-", "out"],
  "model_source": "Exact file name or URL and version",
  "model_permission": "Applicable license or user-provided terms",
  "terminal_evidence": "File and line with the .SUBCKT port list and the source identifying each function"
}
```

For `subckt`, read the exact header and continuation lines. Exclude parameter declarations from the port list. Assign each port to a logical symbol key in header order, using model documentation to disambiguate numeric names. Each key must appear exactly once. An op-amp uses explicit supply pins. A three-pin MOSFET symbol needs a compatible three-port subcircuit. Do not silently connect a fourth bulk terminal.

For `model`, use the exact `.MODEL` entry name. The helper supports a standard diode with `["a","k"]` and an NPN or PNP transistor with `["c","b","e"]`. The order follows the SPICE device convention even when package numbers differ. Other device types need a compatible subcircuit or a separate supported symbol.

Use the native packer (PD2, PD10, PK10). With only a source checkout, the command is `cargo xtask part pack <source-directory> <new-file.opart>` at the checkout root. The helper runs it automatically with `--repo`. If neither checkout nor trusted executable is available, retain the mapping and model reference for later validation. If the user requests simulation verification, test a documented operating point with matching conditions in a supported simulator when available. Report the measured result separately.
