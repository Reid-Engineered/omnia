//! Passive patterns: divider, RC and LC filters, pull-up and pull-down, decoupling (`C4.1`).

use super::{Check, Formula, NetRule, PartKind, Pattern, PinClass::P, StructureKind, e};

/// Slots: 0 top resistor (anchor), 1 bottom resistor. Nets: 0 top (power), 1 tap, 2 bottom
/// (ground). `CTC-rec-01`.
pub(super) const DIVIDER: Pattern = Pattern {
    kind: StructureKind::Divider,
    slots: &[PartKind::Resistor, PartKind::Resistor],
    nets: &[NetRule::Power, NetRule::Internal, NetRule::Ground],
    edges: &[e(0, P, 0), e(0, P, 1), e(1, P, 1), e(1, P, 2)],
    check: Check::TwoResistorPins { net: 1 },
    formula: Formula::Ratio { top: 0, bottom: 1 },
};

/// Slots: 0 capacitor (anchor), 1 resistor. Nets: 0 node, 1 ground, 2 input.
pub(super) const RC_LOWPASS: Pattern = Pattern {
    kind: StructureKind::RcLowPass,
    slots: &[PartKind::Capacitor, PartKind::Resistor],
    nets: &[NetRule::Internal, NetRule::Ground, NetRule::NonGround],
    edges: &[e(0, P, 0), e(0, P, 1), e(1, P, 0), e(1, P, 2)],
    check: Check::TwoPassivePins { net: 0 },
    formula: Formula::Rc { r: 1, c: 0 },
};

/// Slots: 0 capacitor (anchor), 1 resistor. Nets: 0 node, 1 input, 2 ground.
pub(super) const RC_HIGHPASS: Pattern = Pattern {
    kind: StructureKind::RcHighPass,
    slots: &[PartKind::Capacitor, PartKind::Resistor],
    nets: &[NetRule::Internal, NetRule::NonGround, NetRule::Ground],
    edges: &[e(0, P, 0), e(0, P, 1), e(1, P, 0), e(1, P, 2)],
    check: Check::TwoPassivePins { net: 0 },
    formula: Formula::Rc { r: 1, c: 0 },
};

/// Slots: 0 inductor (anchor), 1 capacitor. Nets: 0 node, 1 input, 2 ground.
pub(super) const LC_LOWPASS: Pattern = Pattern {
    kind: StructureKind::LcLowPass,
    slots: &[PartKind::Inductor, PartKind::Capacitor],
    nets: &[NetRule::Internal, NetRule::NonGround, NetRule::Ground],
    edges: &[e(0, P, 0), e(0, P, 1), e(1, P, 0), e(1, P, 2)],
    check: Check::TwoPassivePins { net: 0 },
    formula: Formula::Lc { l: 0, c: 1 },
};

/// Slots: 0 inductor (anchor), 1 capacitor. Nets: 0 node, 1 ground, 2 input.
pub(super) const LC_HIGHPASS: Pattern = Pattern {
    kind: StructureKind::LcHighPass,
    slots: &[PartKind::Inductor, PartKind::Capacitor],
    nets: &[NetRule::Internal, NetRule::Ground, NetRule::NonGround],
    edges: &[e(0, P, 0), e(0, P, 1), e(1, P, 0), e(1, P, 2)],
    check: Check::TwoPassivePins { net: 0 },
    formula: Formula::Lc { l: 0, c: 1 },
};

/// Slot: 0 resistor. Nets: 0 power, 1 the pulled net.
pub(super) const PULL_UP: Pattern = Pattern {
    kind: StructureKind::PullUp,
    slots: &[PartKind::Resistor],
    nets: &[NetRule::Power, NetRule::Internal],
    edges: &[e(0, P, 0), e(0, P, 1)],
    check: Check::OthersActive { net: 1 },
    formula: Formula::None,
};

/// Slot: 0 resistor. Nets: 0 ground, 1 the pulled net.
pub(super) const PULL_DOWN: Pattern = Pattern {
    kind: StructureKind::PullDown,
    slots: &[PartKind::Resistor],
    nets: &[NetRule::Ground, NetRule::Internal],
    edges: &[e(0, P, 0), e(0, P, 1)],
    check: Check::OthersActive { net: 1 },
    formula: Formula::None,
};

/// Slot: 0 capacitor. Nets: 0 power, 1 ground.
pub(super) const DECOUPLING: Pattern = Pattern {
    kind: StructureKind::Decoupling,
    slots: &[PartKind::Capacitor],
    nets: &[NetRule::Power, NetRule::Ground],
    edges: &[e(0, P, 0), e(0, P, 1)],
    check: Check::None,
    formula: Formula::None,
};
