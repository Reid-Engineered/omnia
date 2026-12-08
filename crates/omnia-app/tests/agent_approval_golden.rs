//! A4.3: golden tests for [`AgentApprovalDialog`] and [`AgentPreviewGhost`] (`GRAPHITE` and
//! `GRAY` themes at scale factors `1.0`, `1.25`, `1.5`, 1440x900).
//!
//! Renders `Shell` hosting `Workspace` with a schematic sheet, mounted `AgentPreviewGhost`
//! (added/moved/removed parts, wires, labels, and K6 junctions), and `AgentApprovalDialog`
//! anchored at `ModalPlacement::TopRightInset` (`16 px` margin from the sheet area) in both
//! Tier-1 edit mode and Tier-3 destructive overwrite mode.
//!
//! Windows golden PNGs belong under `tests/golden/shell/agent-approval-*.png` and are captured
//! on Windows with `OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test agent_approval_golden`.
//! Skips under `OMNIA_HEADLESS_CI=1` and on Linux/FreeBSD (no `render_to_image`, `T0.8`).

use std::path::Path;

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, px,
    size,
};
use omnia_agent::{
    Tier,
    error::Effect,
    schema::{DocId, EditOp, OrientName, Point as WirePoint},
};
use omnia_app::{
    Shell, Workspace,
    approval::{
        AgentApprovalDialog, ApprovalPrompt, ApprovalPromptDetail, DiffSummary,
        build_preview_ghost_for, summarize_edit_ops,
    },
    keymap,
    persist::{Prefs, RecentFiles},
    theme::{self, ActiveTheme, ThemeChoice},
};
use omnia_doc::{
    Command, Doc, GRID_NM, ItemId, Label, Orient, Part, Pt, Wire, prefs::FollowPolicy,
};
use omnia_golden::{Hooks, SCALE_FACTORS, Shot, Suite, scale_tag};
use omnia_symbols::SymbolLibrary;

const THEMES: [(&str, ThemeChoice); 2] = [
    ("graphite", ThemeChoice::Graphite),
    ("gray", ThemeChoice::Gray),
];

fn pt(x: i32, y: i32) -> Pt {
    Pt {
        x: x * GRID_NM,
        y: y * GRID_NM,
    }
}

fn place_part_cmd(lib: &SymbolLibrary, sym_name: &str, at: Pt, des: &str, value: &str) -> Command {
    let sym = lib.by_name(sym_name).expect("builtin symbol exists");
    let def = lib.get(sym);
    Command::PlacePart {
        part: Part {
            symbol: sym,
            at,
            orient: Orient::IDENTITY,
            designator: des.into(),
            value: value.into(),
        },
        local_pins: def.pins.iter().map(|p| p.at).collect(),
        local_bounds: def.bounds,
        def: omnia_doc::PlaceDef::Unmodelled,
        params: omnia_doc::Params::new(),
    }
}

fn build_demo_doc_and_ghost(
    raw_doc: &Entity<Doc>,
    cx: &mut App,
) -> omnia_canvas::AgentPreviewGhost {
    let lib = SymbolLibrary::builtin();
    let (r1_id, remove_wire_id, remove_label_id, base_rev, base_lineage, fork) =
        raw_doc.update(cx, |doc, _| {
            let ItemId::Part(r1_id) = doc
                .apply(place_part_cmd(
                    &lib,
                    "Resistor-IEEE-Standard",
                    pt(-6, 0),
                    "R1",
                    "10k",
                ))
                .unwrap()
                .added[0]
            else {
                unreachable!();
            };
            let _ = doc
                .apply(place_part_cmd(
                    &lib,
                    "Capacitor-IEEE-NonPolarized",
                    pt(6, 0),
                    "C1",
                    "100n",
                ))
                .unwrap();
            let wire_res = doc
                .apply(Command::AddWires(vec![
                    Wire {
                        a: pt(-4, 0),
                        b: pt(0, 0),
                    },
                    Wire {
                        a: pt(0, 0),
                        b: pt(4, 0),
                    },
                    Wire {
                        a: pt(0, 0),
                        b: pt(0, 4),
                    },
                ]))
                .unwrap();
            let remove_wire_id = wire_res.added[2];
            let remove_label_id = doc
                .apply(Command::AddLabel(Label {
                    at: pt(0, 4),
                    text: "OLD_NET".into(),
                }))
                .unwrap()
                .added[0];
            (
                r1_id,
                remove_wire_id,
                remove_label_id,
                doc.revision(),
                doc.lineage(),
                doc.fork(),
            )
        });

    let mut after = fork.fork();
    let change = after
        .apply(Command::Batch(vec![
            place_part_cmd(&lib, "Resistor-IEEE-Standard", pt(-6, -6), "R2", "4.7k"),
            Command::Move {
                items: vec![ItemId::Part(r1_id)],
                delta: pt(0, -2),
                follow: FollowPolicy::new(false, 10, false).unwrap(),
            },
            Command::Delete {
                items: vec![remove_wire_id, remove_label_id],
                with_wires: false,
            },
            Command::AddWires(vec![Wire {
                a: pt(-4, -6),
                b: pt(2, -6),
            }]),
            Command::AddWires(vec![Wire {
                a: pt(0, -6),
                b: pt(0, -4),
            }]),
            Command::AddLabel(Label {
                at: pt(2, -6),
                text: "CLK_BUF".into(),
            }),
        ]))
        .unwrap();

    build_preview_ghost_for(base_rev, base_lineage, &fork, &after, &change, &lib)
}

fn tier1_prompt() -> ApprovalPrompt {
    let ops = vec![
        EditOp::PlacePart {
            symbol: "Resistor-IEEE-Standard".into(),
            at: WirePoint(pt(-6, -6)),
            orient: OrientName(Orient::IDENTITY),
            designator: "R2".into(),
            value: "4.7k".into(),
        },
        EditOp::AddWires {
            wires: vec![[WirePoint(pt(-4, -6)), WirePoint(pt(2, -6))]],
        },
        EditOp::AddLabel {
            at: WirePoint(pt(2, -6)),
            text: "CLK_BUF".into(),
        },
    ];
    ApprovalPrompt {
        approval_id: "ap-1".into(),
        tier: Tier::Edit,
        effect: Effect::Edit,
        effect_digest: "ed-9c1a7f420e318b05".into(),
        doc_id: DocId(1),
        base_revision: 4,
        tab_name: "Amplifier.omni".into(),
        queue_position: 1,
        queue_total: 2,
        detail: ApprovalPromptDetail::Edit {
            op_count: ops.len(),
            op_breakdown: summarize_edit_ops(&ops),
            diff: DiffSummary {
                added: 4,
                modified: 1,
                removed: 2,
                nets_changed: true,
                truncated: false,
            },
        },
    }
}

fn tier3_prompt() -> ApprovalPrompt {
    ApprovalPrompt {
        approval_id: "ap-2".into(),
        tier: Tier::Destructive,
        effect: Effect::OverwriteFile,
        effect_digest: "ed-3b8f19d04a2c77e1".into(),
        doc_id: DocId(1),
        base_revision: 5,
        tab_name: "Amplifier.omni".into(),
        queue_position: 1,
        queue_total: 1,
        detail: ApprovalPromptDetail::Save {
            display_path: "boards/Amplifier.omni".into(),
            overwrite: true,
            warning: "This will overwrite an existing file on disk.",
        },
    }
}

struct ShotVariant {
    theme_idx: usize,
    tier3: bool,
}

struct Probe {
    tier1_shells: [Entity<Shell>; 2],
    tier3_shells: [Entity<Shell>; 2],
    current: ShotVariant,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = THEMES[self.current.theme_idx].1;
        if !std::ptr::eq(theme::theme(cx), choice.resolve()) {
            cx.set_global(ActiveTheme::new(choice));
        }
        let view = if self.current.tier3 {
            self.tier3_shells[self.current.theme_idx].clone()
        } else {
            self.tier1_shells[self.current.theme_idx].clone()
        };
        div().size_full().child(view)
    }
}

fn build_shell_variant(
    choice: ThemeChoice,
    tier3: bool,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Shell> {
    cx.set_global(ActiveTheme::new(choice));
    let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
    let doc_ent = workspace
        .read(cx)
        .active_document()
        .expect("workspace has active document")
        .clone();
    let raw_doc = doc_ent.read(cx).doc().clone();
    let ghost = build_demo_doc_and_ghost(&raw_doc, cx);
    let canvas = doc_ent.read(cx).canvas().clone();
    canvas.update(cx, |canvas, cx| canvas.mount_overlay(cx));

    let shell = cx.new(|cx| Shell::new(workspace.clone(), window, cx));
    let prompt = if tier3 {
        tier3_prompt()
    } else {
        tier1_prompt()
    };
    let dialog = cx.new(|cx| AgentApprovalDialog::new(prompt, false, cx));
    shell.update(cx, |shell, cx| {
        shell.open_agent_approval_dialog(&workspace, dialog, |_, _| {}, window, cx);
    });
    if !tier3 && let Some(overlay) = canvas.read(cx).overlay() {
        overlay.update(cx, |o, cx| o.set_agent_ghost(Some(ghost), cx));
    }
    shell
}

fn main() {
    let suite = Suite::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/shell"),
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("golden-agent-approval"),
    );
    let content = size(px(1440.0), px(900.0));

    let mut shots = Vec::new();
    for (index, (theme_name, _)) in THEMES.iter().enumerate() {
        for scale_factor in SCALE_FACTORS {
            let tag = scale_tag(scale_factor);
            shots.push(Shot {
                name: format!("agent-approval-{theme_name}-{tag}"),
                scale_factor,
                content: None,
                prepare: Box::new(move |probe: &mut Probe| {
                    probe.current = ShotVariant {
                        theme_idx: index,
                        tier3: false,
                    };
                }),
            });
            shots.push(Shot {
                name: format!("agent-approval-tier3-{theme_name}-{tag}"),
                scale_factor,
                content: None,
                prepare: Box::new(move |probe: &mut Probe| {
                    probe.current = ShotVariant {
                        theme_idx: index,
                        tier3: true,
                    };
                }),
            });
        }
    }

    let build = move |window: &mut Window, cx: &mut App| -> Entity<Probe> {
        omnia_app::load_fonts(cx).expect("register bundled Omnia fonts");
        cx.set_global(Prefs::default());
        cx.set_global(RecentFiles::default());
        cx.bind_keys(keymap::default_bindings());
        window.resize(content);

        let tier1_shells = THEMES.map(|(_, choice)| build_shell_variant(choice, false, window, cx));
        let tier3_shells = THEMES.map(|(_, choice)| build_shell_variant(choice, true, window, cx));
        cx.new(|_| Probe {
            tier1_shells,
            tier3_shells,
            current: ShotVariant {
                theme_idx: 0,
                tier3: false,
            },
        })
    };

    omnia_golden::run_with(
        omnia_app::application(),
        "agent_approval_goldens_match",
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
