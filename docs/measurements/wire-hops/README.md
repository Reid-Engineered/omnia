# Wire hops (WK11, WD13): example and screenshots

Diagnostic images for the optional wire-hop preference. They are not a performance
measurement and certify no budget (AGENTS.md rule 3, canvas plan section 2.1).

| File | What it shows |
| --- | --- |
| `dual-rc-lowpass.omnia` | Example circuit with perpendicular wire crossings |
| `hops-off.png` | The example with hops off (default) |
| `hops-on.png` | The same view with hops on |
| `hops-detail.png` | A close view of one hop |
| `preferences-wire-hops.png` | Preferences > Rendering with the toggle |

**Provenance.** The author of `7d4ee7c3` did not record the capture machine, display scale,
zoom, theme or capture method, and the images carry no embedded metadata. Treat them as
illustrations of the intended look, not as evidence for WD13's guarantees. Those guarantees
are covered by the tests in `crates/omnia-canvas/src/sheet/wires.rs` and `sheet.rs` (`wk11_*`,
`wd13_*`) and `crates/omnia-canvas/src/overlay.rs`
(`wk11_selected_wire_highlight_follows_the_hop`).

**They predate the review follow-up.** They were captured before the hop layout learned to treat
wire ends as connection points and before highlights followed hops. The example has no junction
that a crossing passes through and no selection, so the images are expected to look the same,
but they were not recaptured.

**Not covered:** whether the hop stroke and the K5 wire quads line up with no notch at
fractional display scales such as 125%. The geometry tests run at 1.0×. Check this visually on
the reference machine.
