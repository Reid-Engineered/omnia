//! `S3.4`: golden test target for [`MultimeterView`] (`XMM1`) and [`BodePlotterView`] (`XBP1`)
//! inside `U4.1`'s floating frames (`GRAPHITE` and `GRAY` themes at scale factors `1.0`, `1.25`,
//! `1.5`, 1440x900).
//!
//! Populates `XMM1` from a real `RIS-C` `STC-lin-01` operating-point solve and `XBP1` from a real
//! `RIS-C` `STC-ac-01` RC low-pass AC sweep (`dec 50 10 1Meg`).
//!
//! Windows golden PNGs belong under `tests/golden/sim/{xmm1-multimeter,xbp1-bode}-*.png` and are
//! generated on Windows with `OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test instruments_golden`.
//! Skips under `OMNIA_HEADLESS_CI=1` and on Linux/FreeBSD (no `render_to_image`, `T0.8`).

use std::{path::Path, sync::Arc};

use gpui::{
    AnyView, App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window,
    div, px, size,
};
use omnia_app::{
    Shell, Workspace,
    actions::InstrumentKind,
    instruments::{BodePlotterView, MultimeterMode, MultimeterView},
    persist::{Prefs, RecentFiles},
    theme::{self, ActiveTheme, ThemeChoice},
};
use omnia_circuit::Circuit;
use omnia_doc::{
    Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, ParamValue, PartId, Pt, parse_value,
};
use omnia_golden::{Hooks, SCALE_FACTORS, Shot, Suite, scale_tag};
use omnia_parts::Catalog;
use omnia_sim::{AcSweep, Analysis, CircuitIr, ProbeSpec, SimResult, SolverOptions};
use omnia_sim_risc::RiscEngine;
use omnia_symbols::SymbolLibrary;

const THEMES: [(&str, ThemeChoice); 2] = [
    ("graphite", ThemeChoice::Graphite),
    ("gray", ThemeChoice::Gray),
];
const GROUND: &str = "com";

struct Fixture {
    doc: Doc,
    catalog: Catalog,
    symbols: Arc<SymbolLibrary>,
    next_slot: i32,
}

impl Fixture {
    fn new() -> Self {
        let mut fx = Self {
            doc: Doc::new(),
            catalog: Catalog::builtin(),
            symbols: SymbolLibrary::builtin(),
            next_slot: 0,
        };
        let gnd = fx.place("omnia:ground", "", None);
        fx.connect(gnd, 0, GROUND);
        fx
    }

    fn place(&mut self, source_id: &str, designator: &str, value: Option<&str>) -> PartId {
        let slot = self.next_slot;
        self.next_slot += 1;
        let at = Pt {
            x: (slot % 8) * 24 * PIN_LATTICE_NM,
            y: (slot / 8) * 24 * PIN_LATTICE_NM,
        };
        let cmd = self
            .catalog
            .place_command_with_value(source_id, at, Orient::IDENTITY, designator.into(), value)
            .expect("valid builtin part");
        let change = self.doc.apply(cmd).expect("place part");
        match change.added.as_slice() {
            [ItemId::Part(id)] => *id,
            other => panic!("expected one added part, got {other:?}"),
        }
    }

    fn part(
        &mut self,
        source_id: &str,
        designator: &str,
        value: Option<&str>,
        nets: &[&str],
    ) -> PartId {
        let part = self.place(source_id, designator, value);
        for (idx, net) in nets.iter().enumerate() {
            self.connect(part, idx, net);
        }
        part
    }

    fn connect(&mut self, part: PartId, idx: usize, net: &str) {
        let at = self.doc.pins(part).expect("part pins")[idx];
        self.doc
            .apply(Command::AddLabel(Label {
                at,
                text: net.into(),
            }))
            .expect("add label");
    }

    fn set_real(&mut self, part: PartId, name: &str, raw: &str, unit: Option<&str>) {
        let value = parse_value(raw, unit).expect("valid real value");
        self.doc
            .apply(Command::SetParam {
                part,
                name: name.into(),
                value: Some(ParamValue::Real {
                    raw: raw.into(),
                    value,
                }),
            })
            .expect("set param");
    }

    fn run(&self, analysis: Analysis, probes: &[ProbeSpec]) -> SimResult {
        let circuit = Circuit::build(&self.doc, &self.symbols);
        let bindings = circuit.bindings(&self.doc).expect("fresh bindings");
        let (ir, map) =
            CircuitIr::lower(&self.doc, &bindings, &analysis, probes).expect("lower circuit");
        let engine = RiscEngine::with_options(SolverOptions::DIFFERENTIAL).expect("valid options");
        engine
            .start_with_source_map(
                Arc::new(ir),
                Arc::new(map),
                analysis,
                Vec::new(),
                Vec::new(),
            )
            .expect("start RIS-C")
            .wait()
            .expect("wait RIS-C")
    }
}

fn stc_lin_01_result() -> SimResult {
    let mut fx = Fixture::new();
    let v1 = fx.part("omnia:vsource-dc", "V1", Some("10"), &["vin", GROUND]);
    fx.part("omnia:resistor", "R1", Some("1k"), &["vin", "vdiv"]);
    fx.part("omnia:resistor", "R2", Some("2k"), &["vdiv", GROUND]);
    fx.part("omnia:resistor", "R3", Some("1k"), &["vin", "vleft"]);
    fx.part("omnia:resistor", "R4", Some("2k"), &["vleft", GROUND]);
    fx.part("omnia:resistor", "R5", Some("3k"), &["vin", "vright"]);
    fx.part("omnia:resistor", "R6", Some("4k"), &["vright", GROUND]);
    fx.run(
        Analysis::Op,
        &[
            ProbeSpec::net_voltage("vdiv", "vdiv"),
            ProbeSpec::branch_current("i_v1", v1),
        ],
    )
}

fn stc_ac_01_result() -> SimResult {
    let mut fx = Fixture::new();
    let v1 = fx.part("omnia:vsource-ac", "V1", None, &["vin", GROUND]);
    fx.set_real(v1, "ac_mag", "1", Some("V"));
    fx.part("omnia:resistor", "R1", Some("10k"), &["vin", "vrc"]);
    fx.part("omnia:capacitor", "C1", Some("10n"), &["vrc", GROUND]);
    fx.run(
        Analysis::Ac {
            sweep: AcSweep::Dec,
            points: 50,
            f_start_hz: 10.0,
            f_stop_hz: 1e6,
        },
        &[
            ProbeSpec::net_voltage("vin", "vin"),
            ProbeSpec::net_voltage("vrc", "vrc"),
        ],
    )
}

#[derive(Clone, Copy)]
enum InstrumentScene {
    Multimeter,
    MultimeterNegative,
    MultimeterUnavailable,
    Bode,
}

#[derive(Clone, Copy)]
struct ShotVariant {
    theme_idx: usize,
    scene: InstrumentScene,
}

struct Probe {
    multimeter_shells: [Entity<Shell>; 2],
    bode_shells: [Entity<Shell>; 2],
    negative_shells: [Entity<Shell>; 2],
    unavailable_shells: [Entity<Shell>; 2],
    current: ShotVariant,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = THEMES[self.current.theme_idx].1;
        if !std::ptr::eq(theme::theme(cx), choice.resolve()) {
            cx.set_global(ActiveTheme::new(choice));
        }
        let view = match self.current.scene {
            InstrumentScene::Multimeter => self.multimeter_shells[self.current.theme_idx].clone(),
            InstrumentScene::MultimeterNegative => {
                self.negative_shells[self.current.theme_idx].clone()
            }
            InstrumentScene::MultimeterUnavailable => {
                self.unavailable_shells[self.current.theme_idx].clone()
            }
            InstrumentScene::Bode => self.bode_shells[self.current.theme_idx].clone(),
        };
        div().size_full().child(view)
    }
}

fn build_shell_scene(
    choice: ThemeChoice,
    scene: InstrumentScene,
    lin_result: &SimResult,
    ac_result: &SimResult,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Shell> {
    cx.set_global(ActiveTheme::new(choice));
    let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
    let layer = workspace
        .read(cx)
        .instrument_layer()
        .expect("workspace has instrument layer")
        .clone();
    match scene {
        InstrumentScene::Multimeter
        | InstrumentScene::MultimeterNegative
        | InstrumentScene::MultimeterUnavailable => {
            let mm = cx.new(|_| MultimeterView::new());
            mm.update(cx, |view, cx| {
                view.update_from_result(lin_result, Some("vdiv"), Some("i_v1"), cx)
                    .expect("STC-lin-01 result");
                match scene {
                    InstrumentScene::MultimeterNegative => {
                        view.set_mode_silent(MultimeterMode::DcI, cx)
                    }
                    InstrumentScene::MultimeterUnavailable => {
                        view.set_mode_silent(MultimeterMode::AcV, cx)
                    }
                    _ => {}
                }
            });
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Multimeter, window, cx);
                let content: AnyView = mm.into();
                layer.set_content(InstrumentKind::Multimeter, content, cx);
            });
        }
        InstrumentScene::Bode => {
            let bode = cx.new(|_| BodePlotterView::new());
            bode.update(cx, |view, cx| {
                view.set_transfer_from_result(ac_result, "vin", "vrc", cx)
                    .expect("STC-ac-01 result");
            });
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::BodePlotter, window, cx);
                let content: AnyView = bode.into();
                layer.set_content(InstrumentKind::BodePlotter, content, cx);
            });
        }
    }
    cx.new(|cx| Shell::new(workspace, window, cx))
}

fn main() {
    let suite = Suite::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/sim"),
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden-sim-instruments"),
    );
    let content = size(px(1440.0), px(900.0));

    let mut shots = Vec::new();
    for (scene, prefix) in [
        (InstrumentScene::Multimeter, "xmm1-multimeter"),
        (InstrumentScene::Bode, "xbp1-bode"),
        (InstrumentScene::MultimeterNegative, "xmm1-negative"),
        (InstrumentScene::MultimeterUnavailable, "xmm1-unavailable"),
    ] {
        for (theme_idx, (theme_name, _)) in THEMES.iter().enumerate() {
            for scale_factor in SCALE_FACTORS {
                shots.push(Shot {
                    name: format!("{prefix}-{theme_name}-{}", scale_tag(scale_factor)),
                    scale_factor,
                    content: None,
                    prepare: Box::new(move |probe: &mut Probe| {
                        probe.current = ShotVariant { theme_idx, scene };
                    }),
                });
            }
        }
    }

    let build = move |window: &mut Window, cx: &mut App| -> Entity<Probe> {
        omnia_app::load_fonts(cx).expect("register bundled Omnia fonts");
        cx.set_global(Prefs::default());
        cx.set_global(RecentFiles::default());
        let lin_result = stc_lin_01_result();
        let ac_result = stc_ac_01_result();
        let multimeter_shells = THEMES.map(|(_, choice)| {
            build_shell_scene(
                choice,
                InstrumentScene::Multimeter,
                &lin_result,
                &ac_result,
                window,
                cx,
            )
        });
        let bode_shells = THEMES.map(|(_, choice)| {
            build_shell_scene(
                choice,
                InstrumentScene::Bode,
                &lin_result,
                &ac_result,
                window,
                cx,
            )
        });
        let negative_shells = THEMES.map(|(_, choice)| {
            build_shell_scene(
                choice,
                InstrumentScene::MultimeterNegative,
                &lin_result,
                &ac_result,
                window,
                cx,
            )
        });
        let unavailable_shells = THEMES.map(|(_, choice)| {
            build_shell_scene(
                choice,
                InstrumentScene::MultimeterUnavailable,
                &lin_result,
                &ac_result,
                window,
                cx,
            )
        });
        cx.new(|_| Probe {
            negative_shells,
            unavailable_shells,
            multimeter_shells,
            bode_shells,
            current: ShotVariant {
                theme_idx: 0,
                scene: InstrumentScene::Multimeter,
            },
        })
    };

    omnia_golden::run_with(
        omnia_app::application(),
        "instruments_goldens_match",
        &suite,
        content,
        Hooks {
            set_scale_factor: |window, sf| window.set_scale_factor(sf),
            render_to_image: |window| window.render_to_image().map_err(|e| e.to_string()),
        },
        build,
        shots,
    );
}
