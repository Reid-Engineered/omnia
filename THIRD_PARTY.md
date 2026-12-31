# Third-party assets

## electronic-symbols

Schematic symbols on the canvas, in the parts toolbar and on the Home screen come from
[chris-pikul/electronic-symbols](https://github.com/chris-pikul/electronic-symbols)
(IEEE and common-style SVGs), vendored in `vendor/electronic-symbols/`.

MIT License, Copyright (c) 2022 Chris Pikul. Full text: `vendor/electronic-symbols/LICENSE`.

`design/symbols.mjs` reads the SVGs and turns them into FigCraft vectors (it rotates, mirrors and scales
the paths and sets the stroke weight); the drawings themselves are not modified.

## Asimovian

The Omnia wordmark is set in [Asimovian](https://github.com/carolinashort/asimovian) by Carolina Short,
vendored in `vendor/asimovian/` (fonts, OFL.txt, AUTHORS, README). SIL Open Font License 1.1.
`design/build-wordmark.mjs` outlines the glyphs from the TTF (via opentype.js), so the wordmark in the
FigCraft file is vector paths and the font does not need to be installed.

## Tabler Icons

Interface icons (toolbar, window controls, instruments strip, Home navigation, menus and dialogs)
come from [Tabler Icons](https://github.com/tabler/tabler-icons) v3.19.0 by Paweł Kuna. Only the
outline icons the mockup and shell use are vendored in `vendor/tabler-icons/outline/`. MIT License,
full text in `vendor/tabler-icons/LICENSE`.

Added for the application shell (`UD17`, v3.19.0 outline): `alert-triangle`, `check`,
`chevron-left`, `chevron-right`, `file`, `info-circle`, `keyboard`, `layout-bottombar`,
`layout-sidebar`, `restore`, `settings`, `table`, `trash`.

## Inter

UI and canvas label sans-serif font, from
[rsms/inter](https://github.com/rsms/inter) v4.1 (`Inter-4.1.zip`, `extras/ttf/`). Only the
static hinted weights the mockup uses (400 Regular, 500 Medium, 600 SemiBold) are vendored in
`vendor/fonts/inter/`.

SIL Open Font License 1.1, Copyright (c) 2016 The Inter Project Authors. Full text:
`vendor/fonts/inter/LICENSE.txt`.

## Source Code Pro

Monospace font for numeric readouts, tags and shortcuts, from
[adobe-fonts/source-code-pro](https://github.com/adobe-fonts/source-code-pro) release
`2.042R-u/1.062R-i/1.026R-vf` (`TTF-source-code-pro-2.042R-u_1.062R-i.zip`). Only the weights
the mockup uses (400 Regular, 500 Medium, 600 Semibold) are vendored in
`vendor/fonts/source-code-pro/`.

SIL Open Font License 1.1, Copyright © 2023 Adobe (Reserved Font Name 'Source'). Full text:
`vendor/fonts/source-code-pro/LICENSE.md`.

## Chakra Petch

Utilitarian view, panel and drawer heading font (`Projects`, `Preferences`, `Plugins`, `Place part`,
`Toolbox`, `Spreadsheet`, `Transient`), from [Cadson Demak / Chakra Petch](https://github.com/cadsondemak/Chakra-Petch)
via Google Fonts (`ofl/chakrapetch/`). Only the static weights the 0.1 screens use (500 Medium,
600 SemiBold) are vendored in `vendor/fonts/chakra-petch/`.

SIL Open Font License 1.1, Copyright 2018 The Chakra Petch Project Authors. Full text:
`vendor/fonts/chakra-petch/OFL.txt`.

## GPUI input example

The text field (UD16) adapts the input handler and element wiring from
[GPUI's input example](https://github.com/zed-industries/zed/blob/15d136bf8e72ae43b284183ec46940c009460f5c/crates/gpui/examples/input.rs)
at the pinned revision. Omnia adds its own key handling, single-line editing, theme tokens
and shaped-line caching. [Apache License 2.0](https://github.com/zed-industries/zed/blob/15d136bf8e72ae43b284183ec46940c009460f5c/LICENSE-APACHE).

## Bundled SPICE models

Every model file under `library/models/` carries an explicit SPDX licence from the `PK11`
allow-list and is verified by `cargo xtask parts --check` (`PD11`, `PQ7`):

- `library/models/diodes/rectifier.lib` — `CC0-1.0` (original generic rectifier).
- `library/models/transistors/gain-classes.lib` — `CC0-1.0` (original generic BJT gain classes).
- `library/models/diodes/diode-signal.lib` — `CC0-1.0` (authored for Omnia; generic small-signal
  silicon diode model).
- `library/models/opamps/opamp-generic.lib` — `CC0-1.0` (authored for Omnia; behavioural
  voltage-feedback operational amplifier macromodel).
- `library/models/opamps/opamp-gp.lib` — `CC0-1.0` (authored for Omnia; general-purpose bipolar
  operational amplifier macromodel).
- `library/models/opamps/opamp-jfet.lib` — `CC0-1.0` (authored for Omnia; JFET-input operational
  amplifier macromodel).
- `library/models/optoelectronics/optocoupler-npn.lib` — `CC0-1.0` (authored for Omnia; generic
  four-pin LED and NPN phototransistor optocoupler macromodel).
- `library/models/transistors/bjt-gp.lib` — `CC0-1.0` (authored for Omnia; generic small-signal
  NPN and PNP silicon BJT models).
- `library/models/transistors/mosfet-enh.lib` — `CC0-1.0` (authored for Omnia; generic
  small-signal enhancement NMOS and PMOS MOSFET models).
- `library/models/diodes/power-rectifiers.lib` — `CC0-1.0` (authored for Omnia; generic power and
  fast-recovery silicon rectifier diode models).
- `library/models/diodes/schottky-signal.lib` — `CC0-1.0` (authored for Omnia; generic signal and
  Schottky barrier diode models).
- `library/models/diodes/zener-tvs.lib` — `CC0-1.0` (authored for Omnia; generic E24 Zener and
  TVS clamp diode models).
- `library/models/diodes/leds-opto.lib` — `CC0-1.0` (authored for Omnia; generic LED, photodiode
  and varactor diode models).
- `library/models/transistors/bjt-families.lib` — `CC0-1.0` (authored for Omnia; generic BJT,
  Darlington and phototransistor models).
- `library/models/transistors/mosfet-families.lib` — `CC0-1.0` (authored for Omnia; generic
  enhancement NMOS and PMOS MOSFET models with body diodes).
- `library/models/transistors/jfet-thyristor.lib` — `CC0-1.0` (authored for Omnia; behavioural
  JFET, SCR and TRIAC macromodels).
- `library/models/opamps/opamp-families.lib` — `CC0-1.0` (authored for Omnia; behavioural
  operational amplifier and comparator macromodels).
- `library/models/power/regulators.lib` — `CC0-1.0` (authored for Omnia; behavioural linear
  voltage regulator and shunt reference macromodels).
- `library/models/power/drivers.lib` — `CC0-1.0` (authored for Omnia; behavioural motor, relay and
  MOSFET gate driver macromodels).
- `library/models/logic/gates-timers.lib` — `CC0-1.0` (authored for Omnia; behavioural 555 timer,
  logic gate and flip-flop macromodels).
- `library/models/optoelectronics/opto-families.lib` — `CC0-1.0` (authored for Omnia; generic
  four-pin and six-pin optocoupler models across CTR grades).
- `library/models/sensors/sensor-families.lib` — `CC0-1.0` (authored for Omnia; behavioural
  sensor, lamp and audio transducer models).
- `library/models/electromech/switches-relays-magnetics.lib` — `CC0-1.0` (authored for Omnia;
  behavioural switch, relay, transformer and ferrite-bead models).
- `library/models/passives/specialized-passives.lib` — `CC0-1.0` (authored for Omnia; behavioural
  ESR capacitor, BVD quartz crystal, fuse and varistor models).
- `library/models/sources/batteries.lib` — `CC0-1.0` (authored for Omnia; behavioural battery and
  photovoltaic cell models).

## LibrePCB Base device data

Ordering codes and pad mappings for the additional axial diodes and TO-92 transistors
come from [LibrePCB Base](https://github.com/LibrePCB-Libraries/LibrePCB_Base.lplib/tree/e0c23b51a6551ac42cda4fce27c2ed087f68d69e)
under [CC0-1.0](https://github.com/LibrePCB-Libraries/LibrePCB_Base.lplib/blob/e0c23b51a6551ac42cda4fce27c2ed087f68d69e/LICENSE.txt).
Omnia maps them to its own schematic terminals and generic simulation bindings.
Manufacturer documents are linked for identification. No vendor decks or drawings are bundled.

## ngspice (bundled `libngspice`)

Omnia's reference SPICE engine is [ngspice](https://ngspice.sourceforge.io/) 47, shipped
with one small Omnia patch as a replaceable shared library (`libngspice.so` on Linux,
`libngspice-0.dll` on Windows) next to
`omnia-ngspice-worker`, which loads it at run time (`SD12`, `SINV11`). Omnia's own executables and
Rust crates link no ngspice code.

- **Source:** `ngspice-47.tar.gz`, unmodified,
  `https://downloads.sourceforge.net/project/ngspice/ng-spice-rework/47/ngspice-47.tar.gz`,
  SHA-256 `894e649651f1838a14095e5a5439e7d3aa63e87ede14d283173fda4fcdef675f`. Both build scripts
  refuse any other tarball.
- **Omnia patch:** `scripts/ngspice-patches/0001-optran-minimum-time-step.patch`, applied by both
  build scripts. It adds one statement to `src/spicelib/analysis/optran.c` (Modified BSD) so a
  failed operating point ends instead of possibly running forever (owner decision, 2026-12-27).
  No LGPL file is changed.
- **Recipe:** `scripts/build-ngspice.sh` (Linux) and `scripts/build-ngspice.ps1` (Windows, MSYS2
  UCRT64) hold the pinned URL, checksum and configure flags (`docs/measurements/S0.3.md`):

  ```sh
  ./configure --disable-dependency-tracking --with-ngshared --disable-debug --enable-xspice \
    --disable-cider --disable-klu --disable-osdi --disable-openmp --without-x \
    --with-readline=no --with-editline=no --with-fftw3=no \
    ac_cv_header_sndfile_h=no ac_cv_lib_sndfile_sf_command=no \
    ac_cv_header_samplerate_h=no ac_cv_lib_samplerate_src_process=no CFLAGS="-O2"
  ```

  Only `src/misc`, `src/maths`, `src/frontend`, `src/spicelib` and `src/xspice/{mif,cm,enh,evt,idn}`
  are built; `src/xspice/icm` is skipped. `SOURCE_DATE_EPOCH` is fixed in the scripts so the build
  date inside the library does not vary.
- **Release bundle** (`--bundle` / `-BundleDir`): `libngspice`, `omnia-ngspice-worker`, the
  unmodified source tarball, the Omnia patch, the recipe script, `licenses/`, `BUILD-INFO.txt`,
  `REPLACING-LIBNGSPICE.txt`, `AUDIT.txt` (linked-library audit of both binaries) and
  `MANIFEST.sha256` (SHA-256 of every other file in the bundle). The scripts fail without writing
  a bundle if either binary links a disallowed library.

### Licences, checked against the pinned tarball's `COPYING`

| Part of `ngspice-47` | Licence | In Omnia's `libngspice` |
| --- | --- | --- |
| Core (`spicelib`, `frontend`, `maths`, `misc`) | Modified BSD (BSD-3-Clause), Copyright 1985 - 2018, Regents of the University of California and others | Compiled in |
| `src/maths/sparse` | Unnamed MIT-style licence, compatible with BSD-3-Clause | Compiled in |
| `src/xspice/{mif,cm,enh,evt,idn}` | Public domain (Georgia Tech Research Corporation notice in `COPYING`) | Compiled in |
| `src/frontend/parse-bison.*`, `src/spicelib/parser/inpptree-parser.*` | GNU Bison output under the Bison special exception | Compiled in |
| **`src/frontend/numparam`** (Georg Post, 2002) | **LGPL v2 or later** (file headers and `numparam/readme.txt`; the LGPL v2.1 text is in `COPYING`) | **Compiled in**: upstream `src/Makefile.am` links `libnumparam.la` unconditionally and `./configure` has no switch to drop it |
| `src/maths/KLU` | LGPL v2 | Excluded (`--disable-klu`) |
| `src/tclspice.c` | LGPL v2 | Not built (`--with-ngshared`) |
| `src/osdi` | MPL-2.0 | Excluded (`--disable-osdi`) |
| `src/xspice/icm/table` (`table.cm`) | GPL v2 or later | Excluded (`src/xspice/icm` is not built) |
| `src/xspice/vhdl/ghdl_vpi.c`, `src/xspice/verilog/vpi.c` | GPL (file headers) | Not in upstream's `libngspice_la_LIBADD` and not built by the recipe |
| `fftw3`, `readline`, `editline`, OpenMP, `libsndfile`, `libsamplerate`, X11 | GPL / LGPL system libraries ngspice may auto-detect | Disabled by the flags above; the audit fails if any appears among the library's dependencies |

The owner's decision of 2026-12-02 (`SD12`, `docs/measurements/S0.3.md`) accepts the LGPL `numparam`
code inside a user-replaceable shared library; `numparam` itself is unmodified.
How the bundle meets LGPL v2.1 section 6
for it:

- `libngspice` is a separate shared library loaded at run time by `omnia-ngspice-worker`
  (`libloading`); no Omnia program links it, so a user can replace it with a modified build
  without relinking anything.
- The bundle contains the complete upstream ngspice source (`source/ngspice-47.tar.gz`), the
  Omnia patch applied to it (`source/ngspice-patches/`), the build recipe, the ngspice
  `COPYING` (LGPL v2.1 text included) and `numparam` readme under
  `licenses/`, and `REPLACING-LIBNGSPICE.txt` with the replacement steps.
- Windows bundles also carry the MinGW runtime DLLs the library imports, directly or through
  each other (`libstdc++-6.dll`, `libgcc_s_seh-1.dll`, `libwinpthread-1.dll`): system compiler runtimes, exempt under `SD12`.
  `libstdc++` and `libgcc_s` are GPL with the GCC Runtime Library Exception.

The Modified BSD licence text of ngspice (verbatim from `COPYING`, whitespace aside):

```text
Copyright 1985 - 2018, Regents of the University of California and others

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice,
this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
this list of conditions and the following disclaimer in the documentation
and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
contributors may be used to endorse or promote products derived from this
software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

The full licence texts (ngspice `COPYING`, including the LGPL v2.1 text) are inside the pinned
tarball and inside every release bundle under `licenses/`.

## RIS-C

The pure-Rust SPICE engine `omnia-sim-risc` wraps is
[`risc-c`](https://github.com/Reid-Engineered/RIS-C), pinned to commit
`1ef3f8dc3f3405c7f70e11b4e3530eb085726b1a` in the workspace `Cargo.toml` (`SD6`, `SQ4`) and
statically linked into Omnia. BSD-3-Clause, `LICENSE` at that commit:

```text
Copyright 2026, Rust SPICE contributors
Portions copyright 1985 - 2018, Regents of the University of California and others
```

followed by the same three-clause Modified BSD conditions and disclaimer as reproduced for ngspice
above. RIS-C's `THIRD_PARTY_NOTICES` at that commit records that its device equations follow
ngspice / Berkeley SPICE (Copyright 1990 Regents of the University of California; Thomas L. Quarles
1985; diode modifications by Paolo Nenzi, Dietmar Warning and Arpad Buermen; switch reference
authors Gordon Jacobs and Jon Engelbert), and lists its Rust dependencies Peroxide (MIT OR
Apache-2.0), faer (MIT), num-complex (MIT OR Apache-2.0) and thiserror (MIT OR Apache-2.0).
`cargo deny check` rejects any dependency whose licence is outside the allow-list in `deny.toml`
(no GPL or LGPL), which covers `risc-c` and its transitive crates (`SINV11`).

## Electrical accuracy verification dependencies (test-only)

The `omnia-sim-tests` crate (`tests/sim/Cargo.toml`) is test-support only and is excluded from all
shipped binaries (`EAD1`, `EAQ1`). Its numerical, hashing, serialization and property-testing
dependencies are already resolved in `Cargo.lock` and verified by `cargo deny check`:

- `num-bigint`, `num-rational`, `num-complex`, `num-traits` — `MIT OR Apache-2.0` (exact rational
  and complex reference arithmetic for `EA0.2`/`EA1.1`/`EA1.2`).
- `sha2` — `MIT OR Apache-2.0` (canonical SHA-256 digests for cases, anchors, references and
  budgets under `EAK1`/`EAD4`).
- `toml`, `serde`, `serde_json` — `MIT OR Apache-2.0` (strict TOML budget manifests and canonical
  JSON serialization with `float_roundtrip`).
- `proptest` — `MIT OR Apache-2.0` (dev-dependency for determinism and tolerance property tests).

## Release archives

A release archive (`scripts/package-release.{sh,ps1}`, [docs/release-plan.md](docs/release-plan.md))
carries this file, `LICENSE`, `NOTICE` and `BRAND.md` at its top level. The ngspice material
described above sits unchanged in its `ngspice/` directory: `licenses/` (ngspice `COPYING`, the
`numparam` readme and, on Windows, the MinGW runtime notice and licence texts), `source/` (the
unmodified `ngspice-47.tar.gz`, the Omnia patch to it and the build recipe) and `REPLACING-LIBNGSPICE.txt` (LGPLv2.1
section 6). The licence notices of the Rust crates compiled into `omnia-app`, `omnia` and
`omnia-ngspice-worker` are an open release item (`RQ2` in the release plan); an archive that
includes them carries them as `THIRD_PARTY-RUST.txt`.
