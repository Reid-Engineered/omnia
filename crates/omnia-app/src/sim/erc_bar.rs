//! Status-bar ERC indicator (S3.1; `SD8`, `UK6`): error/warning counts from the
//! debounced background ERC, with click-to-jump diagnostics.
//!
//! It is its own view embedded in [`StatusBar`](crate::status_bar::StatusBar)'s ERC
//! slot, the way the toolbar embeds its part picker: it re-renders only when fresh
//! diagnostics land, and clicking it cycles through the diagnostics' parts,
//! emitting [`ErcBarEvent::JumpTo`] for the workspace to select on the sheet.
//! Pointer activation follows `UQ14`/`UG15`/`UG16` (`no_pointer_focus` + mouse-down/up
//! rather than `Div::on_click`) so clicking it never moves GPUI focus or repaints the sheet.

use crate::{theme, widgets::button::no_pointer_focus};
use gpui::{
    Context, EventEmitter, IntoElement, MouseButton, Render, Role, SharedString, Window, div,
    prelude::*, px,
};
use omnia_doc::PartId;
use omnia_sim::{ErcDiagnostic, ErcSeverity};
use omnia_theme::Theme;

/// What the indicator shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErcSummary {
    /// ERC has not run for the current document yet.
    NotRun { stale: bool },
    /// Fresh diagnostics: `(errors, warnings)`, plus whether run results are stale.
    Fresh {
        errors: usize,
        warnings: usize,
        stale: bool,
    },
}

impl ErcSummary {
    /// Indicator text (kept short: the slot reserves `ERC_RESERVE` px, UK6).
    pub fn label(&self) -> SharedString {
        match self {
            Self::NotRun { stale: false } => "ERC not run".into(),
            Self::NotRun { stale: true } => "ERC not run · stale".into(),
            Self::Fresh {
                errors: 0,
                warnings: 0,
                stale: false,
            } => "ERC clear".into(),
            Self::Fresh {
                errors: 0,
                warnings: 0,
                stale: true,
            } => "ERC clear · stale".into(),
            Self::Fresh {
                errors,
                warnings,
                stale,
            } => {
                let mut text = format!("ERC {errors} err · {warnings} warn");
                if *stale {
                    text.push_str(" · stale");
                }
                text.into()
            }
        }
    }

    fn has_errors(&self) -> bool {
        matches!(self, Self::Fresh { errors, .. } if *errors > 0)
    }

    fn has_warnings(&self) -> bool {
        matches!(self, Self::Fresh { warnings, .. } if *warnings > 0)
    }
}

/// Events from the ERC indicator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErcBarEvent {
    /// Select this part on the sheet (click-to-jump, S3.1).
    JumpTo(PartId),
}

pub struct ErcBar {
    summary: ErcSummary,
    /// Parts attributed to the current diagnostics, in diagnostic order.
    targets: Vec<PartId>,
    /// Next target a click jumps to (cycles).
    next: usize,
    /// Local press tracking for `UG16`-clean mouse-down/up activation (never notifies).
    pressed: bool,
    theme: &'static Theme,
    renders: u64,
}

impl EventEmitter<ErcBarEvent> for ErcBar {}

impl ErcBar {
    pub fn new(theme: &'static Theme) -> Self {
        Self {
            summary: ErcSummary::NotRun { stale: false },
            targets: Vec::new(),
            next: 0,
            pressed: false,
            theme,
            renders: 0,
        }
    }

    /// Updates the theme used when rendering the ERC indicator (`U3.2`).
    pub fn set_theme(&mut self, theme: &'static Theme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            cx.notify();
        }
    }

    /// Resets the indicator to `NotRun` (e.g. before the first debounced ERC lands).
    pub fn set_not_run(&mut self, stale: bool, cx: &mut Context<Self>) {
        let summary = ErcSummary::NotRun { stale };
        if self.summary != summary || !self.targets.is_empty() {
            self.summary = summary;
            self.targets.clear();
            self.next = 0;
            cx.notify();
        }
    }

    /// Replaces the shown diagnostics (fresh ERC for the live document).
    /// Zero-allocation early-return when neither summary nor target parts changed.
    pub fn set_diagnostics(
        &mut self,
        diagnostics: &[ErcDiagnostic],
        stale: bool,
        cx: &mut Context<Self>,
    ) {
        let mut errors = 0usize;
        let mut warnings = 0usize;
        for d in diagnostics {
            match d.severity {
                ErcSeverity::Error => errors += 1,
                ErcSeverity::Warning => warnings += 1,
                ErcSeverity::Info => {}
            }
        }
        let summary = ErcSummary::Fresh {
            errors,
            warnings,
            stale,
        };
        let targets_unchanged = self
            .targets
            .iter()
            .copied()
            .eq(diagnostics.iter().flat_map(|d| d.parts.iter().copied()));
        if summary == self.summary && targets_unchanged {
            return;
        }
        self.summary = summary;
        if !targets_unchanged {
            self.targets.clear();
            self.targets
                .extend(diagnostics.iter().flat_map(|d| d.parts.iter().copied()));
            self.next = 0;
        }
        cx.notify();
    }

    /// Updates the stale flag without discarding shown diagnostics (`SD11`, `SQ7`).
    pub fn set_stale(&mut self, stale: bool, cx: &mut Context<Self>) {
        let next = match self.summary {
            ErcSummary::NotRun { .. } => ErcSummary::NotRun { stale },
            ErcSummary::Fresh {
                errors, warnings, ..
            } => ErcSummary::Fresh {
                errors,
                warnings,
                stale,
            },
        };
        if next != self.summary {
            self.summary = next;
            cx.notify();
        }
    }

    /// The part the next click jumps to, if diagnostics name one.
    pub fn next_target(&self) -> Option<PartId> {
        self.targets.get(self.next).copied()
    }

    pub fn summary(&self) -> &ErcSummary {
        &self.summary
    }

    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn jump(&mut self, cx: &mut Context<Self>) {
        if let Some(part) = self.next_target() {
            self.next = (self.next + 1) % self.targets.len().max(1);
            cx.emit(ErcBarEvent::JumpTo(part));
        }
    }
}

impl Render for ErcBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let label = self.summary.label();
        let dot = if self.summary.has_errors() {
            self.theme.mark_conflict
        } else if self.summary.has_warnings() {
            self.theme.highlight
        } else {
            self.theme.text_secondary
        };
        no_pointer_focus(div().id("status-erc"))
            .debug_selector(|| "status-erc".to_owned())
            .role(Role::Button)
            .aria_label(label.clone())
            .flex()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.pressed = true;
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if std::mem::take(&mut this.pressed) {
                        this.jump(cx);
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.pressed = false;
                }),
            )
            .child(
                div()
                    .w(px(8.0))
                    .h(px(8.0))
                    .rounded_full()
                    .bg(theme::color(dot)),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(12.0))
                    .text_color(theme::color(self.theme.text_secondary))
                    .child(label),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use omnia_sim::ErcCode;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[gpui::test]
    fn summary_labels_and_click_to_jump_cycle(cx: &mut TestAppContext) {
        let bar = cx.new(|_| ErcBar::new(&omnia_theme::GRAPHITE));
        let jumped: Rc<RefCell<Vec<PartId>>> = Rc::new(RefCell::new(Vec::new()));
        let jumped_sub = jumped.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&bar, move |_, event: &ErcBarEvent, _| {
                let ErcBarEvent::JumpTo(part) = event;
                jumped_sub.borrow_mut().push(*part);
            })
        });

        cx.update(|cx| {
            assert_eq!(bar.read(cx).summary(), &ErcSummary::NotRun { stale: false });
            assert_eq!(bar.read(cx).summary().label().as_ref(), "ERC not run");
        });

        let diagnostics = vec![
            ErcDiagnostic {
                code: ErcCode::Erc009,
                severity: ErcSeverity::Error,
                message: "no simulation model".into(),
                parts: vec![PartId(1), PartId(2)],
                pin: None,
                nets: Vec::new(),
                probe: None,
                requested_net: None,
                hint: None,
            },
            ErcDiagnostic {
                code: ErcCode::Erc008,
                severity: ErcSeverity::Warning,
                message: "implicit supply".into(),
                parts: vec![PartId(3)],
                pin: None,
                nets: Vec::new(),
                probe: None,
                requested_net: None,
                hint: None,
            },
        ];

        cx.update(|cx| {
            bar.update(cx, |b, cx| b.set_diagnostics(&diagnostics, false, cx));
            assert_eq!(
                bar.read(cx).summary().label().as_ref(),
                "ERC 1 err · 1 warn"
            );
            bar.update(cx, |b, cx| b.set_stale(true, cx));
            assert_eq!(
                bar.read(cx).summary().label().as_ref(),
                "ERC 1 err · 1 warn · stale"
            );
            bar.update(cx, |b, cx| {
                b.jump(cx);
                b.jump(cx);
                b.jump(cx);
                b.jump(cx);
            });
        });

        assert_eq!(
            *jumped.borrow(),
            vec![PartId(1), PartId(2), PartId(3), PartId(1)]
        );

        // Re-applying identical diagnostics does not reset `next` (no-op early return).
        cx.update(|cx| {
            assert_eq!(bar.read(cx).next_target(), Some(PartId(2)));
            bar.update(cx, |b, cx| b.set_diagnostics(&diagnostics, true, cx));
            assert_eq!(bar.read(cx).next_target(), Some(PartId(2)));
        });
    }
}
