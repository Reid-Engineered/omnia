# Brand use policy

The "Omnia" name, the wordmark, the globe-O mark, the app icons, the "MCU Picker" mark and the
brand assets built from them are trademarks of Reid-Engineered. These include the files under
`brand/`, the boards under `design/boards/`, the branded mockup renders under `design/mockups/`,
the Omnia mark and wordmark components in `design/omnia.figcraft`, and the MCU Picker mark in
`design/mcu-picker-logo.figcraft`.

These assets are **not** covered by the Apache License, Version 2.0 that covers the code in
this repository, and they are not licensed for reuse. Everything else in `design/` is code or
tokens under that same license — the colour tokens extracted from `design/omnia.figcraft` into
the `omnia-theme` crate (see `xtask/src/tokens.rs`) and the generator scripts
(`design/symbols.mjs`, `design/build-*.mjs`). Note that the license covers the scripts, not the
brand assets they generate.

In particular:

- **No commercial use.** The name or logo may not be used for any commercial purpose —
  including for products, services, campaigns, marketing materials or branding — without the
  express written permission of Reid-Engineered.
- **No impersonation.** The name or logo may not be used in a way that implies affiliation,
  endorsement, sponsorship or official status with Reid-Engineered or with the Omnia project.
- **All other reuse requires written permission**, with two carve-outs:
  - reasonable and customary use in describing the origin of the Work, and reproducing the
    content of the NOTICE file, as Apache-2.0 §6 explicitly permits; and
  - truthful, non-branded nominative reference to the Omnia project — e.g. naming the project
    in a citation, article or documentation — with no implied endorsement and no logo use.

The vendored third-party assets in this repository (schematic symbols, icons, fonts, the
adapted GPUI input example and the bundled SPICE models) are not part of this policy and
remain under their own licences — see [THIRD_PARTY.md](THIRD_PARTY.md).

To request permission for any other use of the brand, open an issue or contact Reid-Engineered.
