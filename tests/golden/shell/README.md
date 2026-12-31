# Workspace goldens (U1.9)

Committed PNGs land here only after UH2 approves the side-by-side in
`docs/measurements/U1.9.md` (see `ui-roadmap.md` U1.9). Generate them on a Windows
development machine with `cargo xtask golden --update`, review every PNG, and commit
`workspace-graphite-{100,125,150}.png` and `workspace-gray-{100,125,150}.png`.

# Home, First boot and dialog goldens (U3.7)

Committed PNGs land here only after UH3 approves the side-by-sides in
`docs/measurements/U3.7.md` (see `ui-roadmap.md` U3.7). The suite is
`crates/omnia-app/tests/home_firstboot_golden.rs`. Generate the goldens on a Windows
development machine with `OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test
home_firstboot_golden`, review every PNG, and commit all 96 after UH8 (`docs/measurements/U9.5.md`):
`<scene>-<theme>-<100|125|150>.png` for the scenes `home`, `home-empty`, `home-recovery`,
`first-boot`, `dialog-preferences`, `dialog-shortcuts`, `dialog-about`,
`dialog-error-missing-file`, `dialog-unsaved-single`, `dialog-unsaved-multi`,
`dialog-recovery-offer`, `home-projects-empty`, `home-projects`, `home-project`,
`home-project-missing` and `dialog-new-project`, in the themes `graphite` and `gray`. Non-authoritative macOS
candidates are in `docs/measurements/U3.7/`.
