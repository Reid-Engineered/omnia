//! Op-amp patterns: inverting, non-inverting and follower (`C4.1`). The op-amp is the anchor
//! (the rarest part kind in each).

use super::{
    Check, Formula, NetRule, PartKind, Pattern,
    PinClass::{InN, InP, Out, P},
    StructureKind, e,
};

/// Slots: 0 op-amp, 1 feedback resistor, 2 input resistor. Nets: 0 out, 1 `in-` node,
/// 2 `in+` reference (ground), 3 input.
pub(super) const INVERTING: Pattern = Pattern {
    kind: StructureKind::OpAmpInverting,
    slots: &[PartKind::OpAmp, PartKind::Resistor, PartKind::Resistor],
    nets: &[
        NetRule::Internal,
        NetRule::Internal,
        NetRule::Ground,
        NetRule::NonGround,
    ],
    edges: &[
        e(0, Out, 0),
        e(0, InN, 1),
        e(0, InP, 2),
        e(1, P, 1),
        e(1, P, 0),
        e(2, P, 1),
        e(2, P, 3),
    ],
    check: Check::TwoResistorPins { net: 1 },
    formula: Formula::InvertingGain { f: 1, i: 2 },
};

/// Slots: 0 op-amp, 1 feedback resistor, 2 gain resistor. Nets: 0 out, 1 `in-` node,
/// 2 `in+` input, 3 ground.
pub(super) const NON_INVERTING: Pattern = Pattern {
    kind: StructureKind::OpAmpNonInverting,
    slots: &[PartKind::OpAmp, PartKind::Resistor, PartKind::Resistor],
    nets: &[
        NetRule::Internal,
        NetRule::Internal,
        NetRule::NonGround,
        NetRule::Ground,
    ],
    edges: &[
        e(0, Out, 0),
        e(0, InN, 1),
        e(0, InP, 2),
        e(1, P, 1),
        e(1, P, 0),
        e(2, P, 1),
        e(2, P, 3),
    ],
    check: Check::TwoResistorPins { net: 1 },
    formula: Formula::NonInvertingGain { f: 1, g: 2 },
};

/// Slot: 0 op-amp. Nets: 0 out and `in-` (one net), 1 `in+` input.
pub(super) const FOLLOWER: Pattern = Pattern {
    kind: StructureKind::OpAmpFollower,
    slots: &[PartKind::OpAmp],
    nets: &[NetRule::Internal, NetRule::NonGround],
    edges: &[e(0, Out, 0), e(0, InN, 0), e(0, InP, 1)],
    check: Check::None,
    formula: Formula::None,
};
