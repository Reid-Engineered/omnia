use gpui::{
    Context, Entity, InputEvent as _, IntoElement, ParentElement, Render, StyleRefinement, Styled,
    TestAppContext, TouchEvent, TouchId, TouchPhase, Window, canvas, div, point, prelude::*, px,
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
enum ReadPhase {
    Render,
    Prepaint,
    Paint,
    DeferredPrepaint,
    DeferredPaint,
    RolledBackPrepaint,
}

type Samples = Rc<Cell<(bool, bool)>>;
fn record(window: &Window, samples: &Samples) {
    samples.set((
        window.last_input_was_keyboard(),
        window.last_input_was_touch(),
    ));
}

struct Probe {
    phase: Option<ReadPhase>,
    renders: usize,
    samples: Samples,
}
impl Render for Probe {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let phase = self.phase;
        if matches!(phase, Some(ReadPhase::Render)) {
            record(window, &self.samples);
        }
        let prepaint_samples = self.samples.clone();
        let paint_samples = self.samples.clone();
        canvas(
            move |bounds, window, cx| {
                if matches!(phase, Some(ReadPhase::RolledBackPrepaint)) {
                    let result: Result<(), ()> = window.transact(|window| {
                        record(window, &prepaint_samples);
                        Err(())
                    });
                    assert!(result.is_err());
                }
                if matches!(phase, Some(ReadPhase::Prepaint)) {
                    record(window, &prepaint_samples);
                }
                if matches!(
                    phase,
                    Some(ReadPhase::DeferredPrepaint | ReadPhase::DeferredPaint)
                ) {
                    let prepaint = prepaint_samples.clone();
                    let paint = prepaint_samples.clone();
                    let mut deferred = canvas(
                        move |_, window, _| {
                            if matches!(phase, Some(ReadPhase::DeferredPrepaint)) {
                                record(window, &prepaint);
                            }
                        },
                        move |_, (), window, _| {
                            if matches!(phase, Some(ReadPhase::DeferredPaint)) {
                                record(window, &paint);
                            }
                        },
                    )
                    .size(px(10.))
                    .into_any_element();
                    deferred.layout_as_root(gpui::size(px(10.), px(10.)).into(), window, cx);
                    window.defer_draw(deferred, bounds.origin, 1, None);
                }
            },
            move |_, (), window, _| {
                if matches!(phase, Some(ReadPhase::Paint)) {
                    record(window, &paint_samples);
                }
            },
        )
        .size(px(10.))
    }
}
struct CachedParent(Entity<Probe>);
impl Render for CachedParent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            self.0
                .clone()
                .cached(StyleRefinement::default().size(px(20.))),
        )
    }
}
struct Root {
    parent: Entity<CachedParent>,
    independent: Entity<Probe>,
    show_reader: bool,
}
impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(
                self.independent
                    .clone()
                    .cached(StyleRefinement::default().size(px(20.))),
            )
            .when(self.show_reader, |el| {
                el.child(
                    self.parent
                        .clone()
                        .cached(StyleRefinement::default().size(px(20.))),
                )
            })
    }
}

#[gpui::test]
fn u6_5_input_modality_tracks_drawing_reads_through_cached_and_deferred_replay(
    cx: &mut TestAppContext,
) {
    for phase in [
        ReadPhase::Render,
        ReadPhase::Prepaint,
        ReadPhase::Paint,
        ReadPhase::DeferredPrepaint,
        ReadPhase::DeferredPaint,
        ReadPhase::RolledBackPrepaint,
    ] {
        let samples = Rc::new(Cell::new((false, false)));
        let reader = cx.new(|_| Probe {
            phase: Some(phase),
            renders: 0,
            samples: samples.clone(),
        });
        let independent = cx.new(|_| Probe {
            phase: None,
            renders: 0,
            samples: Rc::default(),
        });
        let parent = cx.new(|_| CachedParent(reader.clone()));
        let (root, cx) = cx.add_window_view(|_, _| Root {
            parent,
            independent: independent.clone(),
            show_reader: true,
        });
        cx.run_until_parked();
        let baseline = cx.update(|_, cx| independent.read(cx).renders);
        assert_eq!(samples.get(), (false, false));

        // Preserve reads even when both nested cached views replay on an unrelated redraw.
        for expected in [(true, false), (false, false), (false, true), (true, false)] {
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            if expected.0 {
                cx.simulate_keystrokes("a");
            } else if expected.1 {
                cx.update(|window, cx| {
                    window.dispatch_event(
                        TouchEvent {
                            id: TouchId(10),
                            phase: TouchPhase::Started,
                            position: point(px(200.), px(200.)),
                            predicted_position: None,
                            force: None,
                        }
                        .to_platform_input(),
                        cx,
                    );
                });
            } else {
                cx.simulate_mouse_move(point(px(200.), px(200.)), None, gpui::Modifiers::none());
            }
            cx.run_until_parked();
            let expected = if matches!(phase, ReadPhase::RolledBackPrepaint) {
                (false, false)
            } else {
                expected
            };
            assert_eq!(samples.get(), expected);
            cx.update(|_, cx| {
                assert_eq!(
                    independent.read(cx).renders,
                    baseline,
                    "independent cached view must not render for modality changes"
                )
            });
        }
        root.update(cx, |root, cx| {
            root.show_reader = false;
            cx.notify();
        });
        cx.run_until_parked();
        let removed_renders = cx.update(|_, cx| reader.read(cx).renders);
        cx.simulate_mouse_move(point(px(201.), px(201.)), None, gpui::Modifiers::none());
        cx.simulate_keystrokes("b");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(
                reader.read(cx).renders,
                removed_renders,
                "unmounted live views must lose their dependency"
            );
            assert_eq!(independent.read(cx).renders, baseline);
            window.refresh();
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(
                independent.read(cx).renders > baseline,
                "explicit refresh must still invalidate cached content"
            )
        });
    }
}

struct StyledProbe(gpui::FocusHandle);
impl Render for StyledProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let colors = &omnia_theme::GRAPHITE;
        div()
            .id("modality-styled-probe")
            .track_focus(&self.0)
            .size_full()
            .bg(omnia_app::theme::color(colors.bg_panel))
            .hover(|style| style.bg(omnia_app::theme::color(colors.accent_mint)))
            .focus_visible(|style| style.bg(omnia_app::theme::color(colors.mark_conflict)))
    }
}
struct StyledRoot {
    styled: Entity<StyledProbe>,
    independent: Entity<Probe>,
}
impl Render for StyledRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                self.styled
                    .clone()
                    .cached(StyleRefinement::default().size(px(40.))),
            )
            .child(
                self.independent
                    .clone()
                    .cached(StyleRefinement::default().size(px(20.))),
            )
    }
}

#[gpui::test]
fn u6_5_focus_visible_and_hover_update_without_repainting_an_independent_view(
    cx: &mut TestAppContext,
) {
    let independent = cx.new(|_| Probe {
        phase: None,
        renders: 0,
        samples: Rc::default(),
    });
    let styled = cx.new(|cx| StyledProbe(cx.focus_handle()));
    let (_, cx) = cx.add_window_view(|window, cx| {
        let focus = styled.read(cx).0.clone();
        window.focus(&focus, cx);
        StyledRoot {
            styled,
            independent: independent.clone(),
        }
    });
    cx.simulate_mouse_move(point(px(10.), px(10.)), None, gpui::Modifiers::none());
    cx.run_until_parked();
    let baseline = cx.update(|_, cx| independent.read(cx).renders);
    let assert_color = |cx: &mut gpui::VisualTestContext, expected: omnia_theme::Rgba| {
        cx.update(|window, cx| {
            let expected = omnia_app::theme::color(expected);
            assert!(
                window
                    .rendered_scene()
                    .quads
                    .iter()
                    .any(|quad| quad.background == expected.into()),
                "expected hover/focus-visible color must be drawn"
            );
            assert_eq!(
                independent.read(cx).renders,
                baseline,
                "modality styling must not refresh an independent cache"
            );
        });
    };
    assert_color(cx, omnia_theme::GRAPHITE.accent_mint);
    cx.simulate_keystrokes("a");
    cx.run_until_parked();
    assert_color(cx, omnia_theme::GRAPHITE.mark_conflict);
    cx.simulate_mouse_move(point(px(11.), px(10.)), None, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_color(cx, omnia_theme::GRAPHITE.accent_mint);
}
