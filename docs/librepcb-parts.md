# Diode and transistor variants

Place an NPN or PNP transistor, select it, then choose the order code under **Model** in the
inspector, or search for the code in `Place > Browse Components…`. The diodes number their
cathode 1, unlike the generic diode, so place them from the browser. Placement still uses the
original generic default.
The 26 variants use eight generic SPICE models. The “approx.” suffix stays in
the part name when you save a project. No vendor deck is included.

| Order codes | Physical connections | Omnia pin and SPICE order | Approximation |
| --- | --- | --- | --- |
| [1N4001 through 1N4007, -E3/54](https://www.vishay.com/docs/88503/1n4001.pdf) | DO-41, banded cathode on library pad 1 | 1 cathode, 2 anode; SPICE order anode, cathode | Shared rectifier |
| [1N4148](https://diotec.com/request/datasheet/1n4148.pdf) | DO-35, banded cathode on library pad 1 | 1 cathode, 2 anode; SPICE order anode, cathode | Existing signal diode |
| [BC546B, BC547B/C, BC549A/B/C](https://diotec.com/request/datasheet/bc546.pdf) | TO-92 wide, 1 collector, 2 base, 3 emitter | 1 collector, 2 base, 3 emitter | NPN gain groups A, B, C |
| [BC556 through BC559, each A/B/C](https://diotec.com/request/datasheet/bc556.pdf) | TO-92 wide, 1 collector, 2 base, 3 emitter | 1 collector, 2 base, 3 emitter | PNP gain groups A, B, C |

For a diode the unbanded anode is library pad 2. Axial pad numbers are the
library convention. Omnia stores logical schematic pins and has no footprint
in these definitions. Use the linked data sheets for physical orientation
and safe ratings. The rectifiers share forward behaviour across voltage
grades. The transistor models distinguish polarity and illustrative gain,
with the same model for all devices of a given polarity and gain group.
Do not use these models to establish breakdown, noise, thermal limits,
switching performance or production tolerances.

## Reproduce and review

[Evidence](librepcb-parts.json) records the upstream revision, CC0 licence
digest, device UUID, SHA-256 of each original device.lp, ordering code,
physical pin map, data sheet revision and binding. The pinned revision also
fixes the component and package files. Only the reviewed device rows are
converted. Omnia supplies the descriptions, symbols and independent models.
See [third-party notices](../THIRD_PARTY.md#librepcb-base-device-data).

With Python 3.11 or later, run the offline check and the native compiler check
from the repository root.

```sh
python3 scripts/import-librepcb.py
cargo xtask parts --check
cargo test -p omnia-sim-risc --test discrete_variants
```

The first command compares committed evidence and generated TOML. To
independently verify the evidence, use a local clone of
[LibrePCB Base](https://github.com/LibrePCB-Libraries/LibrePCB_Base.lplib)
containing the recorded commit. No checkout of that revision is required.

```sh
python3 scripts/import-librepcb.py --repo /path/to/LibrePCB_Base.lplib
```

To extend the selection, review the upstream licence and each ordering code
against its manufacturer drawing. Update the selection, expected pin maps,
evidence and tests together. Run the command above with `--write`, then
`cargo xtask parts`. Review the diff before committing. The importer reads
Git blobs directly and never downloads data sheets or models.

To export individual archives with JSON evidence, build the native packer
and specify a new output directory. On Windows use `xtask.exe`.

```sh
cargo build -p xtask
python3 scripts/import-librepcb.py --pack /path/to/new-directory --xtask target/debug/xtask
```

These parts use the existing PD11 variant mechanism and PK11 licence policy.
CC0 for the device data does not extend to external manufacturer files.
When sharing a project, remember that embedded SPICE text travels with it.
