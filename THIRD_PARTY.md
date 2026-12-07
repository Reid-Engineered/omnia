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

- `library/models/diodes/diode-signal.lib` — `CC0-1.0` (authored for Omnia; generic small-signal
  silicon diode model).
- `library/models/opamps/opamp-generic.lib` — `CC0-1.0` (authored for Omnia; behavioural
  voltage-feedback operational amplifier macromodel).
- `library/models/opamps/opamp-gp.lib` — `CC0-1.0` (authored for Omnia; general-purpose bipolar
  operational amplifier macromodel).
- `library/models/opamps/opamp-jfet.lib` — `CC0-1.0` (authored for Omnia; JFET-input operational
  amplifier macromodel).
- `library/models/transistors/bjt-gp.lib` — `CC0-1.0` (authored for Omnia; generic small-signal
  NPN and PNP silicon BJT models).
- `library/models/transistors/mosfet-enh.lib` — `CC0-1.0` (authored for Omnia; generic
  small-signal enhancement NMOS and PMOS MOSFET models).
