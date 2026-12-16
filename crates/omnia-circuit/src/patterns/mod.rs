//! The recognition pattern library (`CD12`, `CK11`, `C4.1`).
//!
//! A pattern is data: part slots (slot 0 is the anchor), net variables with a rule each, and
//! edges that join a slot's pin role class to a net variable. [`crate::recognise`] runs one
//! anchored, step-capped backtracking search per anchor over these tables. Edges carry role
//! classes, not pin numbers: both pins of a resistor are class [`PinClass::P`], so swapping a
//! two-terminal part end for end matches the same structure without trying pin orders by number.
//!
//! Every pattern in this library gives each part slot a distinct role, so no two slots are
//! interchangeable and each structure is found from exactly one anchor (its slot 0 part). The
//! only symmetry left is pin symmetry inside a two-terminal part, which the role class absorbs.
//!
//! Radius: every element of every pattern is within three part–net hops of its anchor, walking
//! only through [`NetRule::Internal`] nets (hubs are never walked, `CK7`, `CK11`).

mod opamp;
mod passive;

use crate::graph::EvidenceTier;

/// `CK11`: search steps allowed per anchor and pattern before the result says `truncated`.
pub const RECOGNITION_STEPS_PER_ANCHOR: u32 = 10_000;

/// `CK11`: maximum pattern radius in part–net hops from the anchor, hubs excluded.
pub const PATTERN_RADIUS_HOPS: u8 = 3;

/// The kinds of recognised structure (`CD12`, `C4.1`), in output order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StructureKind {
    /// Two resistors in series from a power net to a ground net; the tap between them is an
    /// internal net.
    Divider,
    /// Series resistor into a node, capacitor from the node to ground.
    RcLowPass,
    /// Series capacitor into a node, resistor from the node to ground.
    RcHighPass,
    /// Series inductor into a node, capacitor from the node to ground.
    LcLowPass,
    /// Series capacitor into a node, inductor from the node to ground.
    LcHighPass,
    /// A resistor from a power net to an internal net whose other pins are all active pins.
    PullUp,
    /// A resistor from a ground net to an internal net whose other pins are all active pins.
    PullDown,
    /// A capacitor directly between a power net and a ground net.
    Decoupling,
    /// Op-amp, `in+` to ground, feedback resistor `out`–`in-`, input resistor `in-`–input.
    OpAmpInverting,
    /// Op-amp, signal on `in+`, feedback resistor `out`–`in-`, gain resistor `in-`–ground.
    OpAmpNonInverting,
    /// Op-amp with `out` tied directly to `in-`.
    OpAmpFollower,
}

impl StructureKind {
    /// Every kind, in output order.
    pub const ALL: [Self; 11] = [
        Self::Divider,
        Self::RcLowPass,
        Self::RcHighPass,
        Self::LcLowPass,
        Self::LcHighPass,
        Self::PullUp,
        Self::PullDown,
        Self::Decoupling,
        Self::OpAmpInverting,
        Self::OpAmpNonInverting,
        Self::OpAmpFollower,
    ];

    /// The `S` record token (section 9.2).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Divider => "divider",
            Self::RcLowPass => "rc_lowpass",
            Self::RcHighPass => "rc_highpass",
            Self::LcLowPass => "lc_lowpass",
            Self::LcHighPass => "lc_highpass",
            Self::PullUp => "pull_up",
            Self::PullDown => "pull_down",
            Self::Decoupling => "decoupling",
            Self::OpAmpInverting => "opamp_inverting",
            Self::OpAmpNonInverting => "opamp_non_inverting",
            Self::OpAmpFollower => "opamp_follower",
        }
    }
}

/// The part kinds patterns place in slots. Classified from the embedded definition only: a
/// part whose definition has no pin table (an unmodelled legacy part) has no kind, because a
/// match must be role-correct (`CK6` `exact`, `C3.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PartKind {
    Resistor,
    Capacitor,
    Inductor,
    OpAmp,
}

/// Pin role classes on pattern edges (`CD12`). Two-terminal passives have two `P` pins; an
/// op-amp has one each of `InP`, `InN` and `Out` (its supply pins carry no class and are not
/// part of any pattern).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PinClass {
    P,
    InP,
    InN,
    Out,
}

/// What a net variable may bind to. A net is a hub when `CK7` says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NetRule {
    /// A non-hub net. The only rule the search walks through to find further slots.
    Internal,
    /// A net of kind `ground` (any hub status). A terminal: never walked.
    Ground,
    /// A net of kind `power` (any hub status). A terminal: never walked.
    Power,
    /// Any net whose kind is not `ground` (any hub status). A terminal: never walked.
    NonGround,
}

impl NetRule {
    /// Whether binding to this net makes the structure's evidence depend on the net's kind
    /// evidence (`CK4`: a ground set only by name is `heuristic`).
    pub(crate) const fn reads_kind(self) -> bool {
        matches!(self, Self::Ground | Self::Power)
    }
}

/// One pattern edge: `slot`'s pin of class `class` lies on net variable `net`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Edge {
    pub(crate) slot: u8,
    pub(crate) class: PinClass,
    pub(crate) net: u8,
}

/// Names of derived values (`CK6` `derived`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DerivedName {
    /// Divider output over input, `R_bottom / (R_top + R_bottom)`.
    Ratio,
    /// RC corner frequency `1 / (2 pi R C)`, in hertz.
    CutoffHz,
    /// LC resonance `1 / (2 pi sqrt(L C))`, in hertz.
    ResonanceHz,
    /// Closed-loop voltage gain: `1 + Rf/Rg` non-inverting, `-Rf/Rin` inverting.
    Gain,
}

impl DerivedName {
    /// The `S` record token.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ratio => "ratio",
            Self::CutoffHz => "cutoff_hz",
            Self::ResonanceHz => "resonance_hz",
            Self::Gain => "gain",
        }
    }
}

/// A value computed from a structure's part values. Present only when every value the formula
/// reads is a positive finite real (the structure's value predicate, `CK6`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Derived {
    pub name: DerivedName,
    pub value: f64,
    /// `derived`, or `heuristic` when the structure itself is `heuristic`.
    pub evidence: EvidenceTier,
}

/// Extra conditions a full binding must meet, checked once every slot is bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Check {
    None,
    /// Net variable `net` carries exactly two resistor pins (the pattern's own).
    TwoResistorPins {
        net: u8,
    },
    /// Net variable `net` carries exactly two pins of two-terminal passives (R, C or L): the
    /// pattern's own.
    TwoPassivePins {
        net: u8,
    },
    /// Every pin on net variable `net` other than slot 0's is an active pin (`input`, `output`
    /// or `bidir`), and there is at least one.
    OthersActive {
        net: u8,
    },
}

/// The formula for a derived value; slot indices name the parts whose values it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Formula {
    None,
    /// `slots[bottom] / (slots[top] + slots[bottom])`.
    Ratio {
        top: u8,
        bottom: u8,
    },
    /// `1 / (2 pi slots[r] slots[c])`.
    Rc {
        r: u8,
        c: u8,
    },
    /// `1 / (2 pi sqrt(slots[l] slots[c]))`.
    Lc {
        l: u8,
        c: u8,
    },
    /// `1 + slots[f] / slots[g]`.
    NonInvertingGain {
        f: u8,
        g: u8,
    },
    /// `-slots[f] / slots[i]`.
    InvertingGain {
        f: u8,
        i: u8,
    },
}

impl Formula {
    /// Evaluates the formula over slot values (`None` for a value that is not a positive
    /// finite real).
    pub(crate) fn eval(self, values: &[Option<f64>]) -> Option<(DerivedName, f64)> {
        let v = |slot: u8| values.get(usize::from(slot)).copied().flatten();
        let out = match self {
            Self::None => return None,
            Self::Ratio { top, bottom } => {
                let (t, b) = (v(top)?, v(bottom)?);
                (DerivedName::Ratio, b / (t + b))
            }
            Self::Rc { r, c } => (
                DerivedName::CutoffHz,
                1.0 / (2.0 * std::f64::consts::PI * v(r)? * v(c)?),
            ),
            Self::Lc { l, c } => (
                DerivedName::ResonanceHz,
                1.0 / (2.0 * std::f64::consts::PI * (v(l)? * v(c)?).sqrt()),
            ),
            Self::NonInvertingGain { f, g } => (DerivedName::Gain, 1.0 + v(f)? / v(g)?),
            Self::InvertingGain { f, i } => (DerivedName::Gain, -(v(f)? / v(i)?)),
        };
        out.1.is_finite().then_some(out)
    }
}

/// One pattern (`CD12`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pattern {
    pub(crate) kind: StructureKind,
    /// Part kind per slot; slot 0 is the anchor, the pattern's rarest part kind.
    pub(crate) slots: &'static [PartKind],
    pub(crate) nets: &'static [NetRule],
    /// Grouped by slot, ascending. Each slot after 0 has at least one edge to an
    /// [`NetRule::Internal`] net that slot 0 binds: the search finds it there
    /// ([`pattern_is_local`]).
    pub(crate) edges: &'static [Edge],
    pub(crate) check: Check,
    pub(crate) formula: Formula,
}

impl Pattern {
    /// This pattern's edges for `slot`.
    pub(crate) fn slot_edges(&self, slot: u8) -> &'static [Edge] {
        let edges = self.edges;
        let start = edges.partition_point(|e| e.slot < slot);
        let end = edges.partition_point(|e| e.slot <= slot);
        &edges[start..end]
    }
}

/// Shorthand for an edge.
pub(crate) const fn e(slot: u8, class: PinClass, net: u8) -> Edge {
    Edge { slot, class, net }
}

/// The whole library in [`StructureKind`] order.
pub(crate) const PATTERNS: [Pattern; 11] = [
    passive::DIVIDER,
    passive::RC_LOWPASS,
    passive::RC_HIGHPASS,
    passive::LC_LOWPASS,
    passive::LC_HIGHPASS,
    passive::PULL_UP,
    passive::PULL_DOWN,
    passive::DECOUPLING,
    opamp::INVERTING,
    opamp::NON_INVERTING,
    opamp::FOLLOWER,
];

/// The library's anchor kinds: which patterns to run for an anchor of each [`PartKind`].
pub(crate) fn patterns_anchored_at(kind: PartKind) -> impl Iterator<Item = &'static Pattern> {
    PATTERNS.iter().filter(move |p| p.slots[0] == kind)
}

/// The shape rules a pattern must meet (`CD12`, `CK11`), checked for the whole library by a
/// unit test and by a debug assertion in `Recognition::build`.
///
/// Bounds: at least one slot and one net variable, no more than the structure arrays hold
/// (`MAX_STRUCTURE_PARTS`, `MAX_STRUCTURE_NETS`), and every edge's slot and net variable in
/// range. Shape: edges grouped by ascending slot; slot 0 has edges and at most three class pins
/// (the class-pin array); every net variable is used by some edge.
///
/// Locality, which local rematch relies on: every [`NetRule::Internal`] net variable is bound by
/// slot 0 (so the anchor's walked nets are exactly its own internal nets, and an edit on any of
/// them puts the anchor in the rematch region, including its step count and `truncated`
/// status); every slot after 0 has an edge to such a net; and the net an extra [`Check`] reads is
/// one of them. Then every part of a match is within two part–net hops of the anchor and every
/// net within [`PATTERN_RADIUS_HOPS`], and the rematch region (core plus one shared non-hub net)
/// is enough.
pub(crate) fn pattern_is_local(p: &Pattern) -> bool {
    use crate::recognise::{MAX_STRUCTURE_NETS, MAX_STRUCTURE_PARTS};
    let bounds = !p.slots.is_empty()
        && p.slots.len() <= MAX_STRUCTURE_PARTS
        && !p.nets.is_empty()
        && p.nets.len() <= MAX_STRUCTURE_NETS
        && p.edges
            .iter()
            .all(|e| usize::from(e.slot) < p.slots.len() && usize::from(e.net) < p.nets.len());
    if !bounds {
        return false;
    }
    let grouped = p.edges.windows(2).all(|w| w[0].slot <= w[1].slot);
    let anchor_edges = p.slot_edges(0).len();
    let anchor_binds = |var: u8| p.edges.iter().any(|e| e.slot == 0 && e.net == var);
    let anchor_internal =
        |var: u8| p.nets[usize::from(var)] == NetRule::Internal && anchor_binds(var);
    let internals_on_anchor = (0..p.nets.len() as u8)
        .all(|v| p.nets[usize::from(v)] != NetRule::Internal || anchor_binds(v));
    let slots_local = (1..p.slots.len() as u8)
        .all(|slot| p.slot_edges(slot).iter().any(|e| anchor_internal(e.net)));
    let check_local = match p.check {
        Check::None => true,
        Check::TwoResistorPins { net }
        | Check::TwoPassivePins { net }
        | Check::OthersActive { net } => usize::from(net) < p.nets.len() && anchor_internal(net),
    };
    let every_net_used = (0..p.nets.len() as u8).all(|v| p.edges.iter().any(|e| e.net == v));
    grouped
        && (1..=3).contains(&anchor_edges)
        && internals_on_anchor
        && slots_local
        && check_local
        && every_net_used
        && PATTERN_RADIUS_HOPS >= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `CD12`, `CK11`: every pattern in the library obeys the locality rule local rematch relies on.
    #[test]
    fn cd12_every_pattern_is_local() {
        for p in &PATTERNS {
            assert!(pattern_is_local(p), "{:?} breaks the locality rule", p.kind);
        }
    }

    /// The rule refuses a pattern whose third slot reaches the anchor only through the second.
    #[test]
    fn cd12_locality_refuses_a_two_hop_slot() {
        const CHAIN: Pattern = Pattern {
            kind: StructureKind::Divider,
            slots: &[PartKind::Resistor, PartKind::Resistor, PartKind::Resistor],
            nets: &[NetRule::Internal, NetRule::Internal, NetRule::Ground],
            edges: &[
                e(0, PinClass::P, 0),
                e(0, PinClass::P, 2),
                e(1, PinClass::P, 0),
                e(1, PinClass::P, 1),
                e(2, PinClass::P, 1),
                e(2, PinClass::P, 2),
            ],
            check: Check::None,
            formula: Formula::None,
        };
        assert!(!pattern_is_local(&CHAIN));
    }

    /// The rule refuses an internal net that slot 0 does not bind, even when each later slot
    /// also touches one of the anchor's internal nets (R2-L6).
    #[test]
    fn cd12_locality_refuses_an_internal_net_off_the_anchor() {
        const OFF: Pattern = Pattern {
            kind: StructureKind::Divider,
            slots: &[PartKind::Resistor, PartKind::Resistor, PartKind::Resistor],
            nets: &[NetRule::Internal, NetRule::Internal, NetRule::Ground],
            edges: &[
                e(0, PinClass::P, 0),
                e(0, PinClass::P, 2),
                e(1, PinClass::P, 0),
                e(1, PinClass::P, 1),
                e(2, PinClass::P, 0),
                e(2, PinClass::P, 1),
            ],
            check: Check::None,
            formula: Formula::None,
        };
        assert!(!pattern_is_local(&OFF));
    }

    /// Out-of-range indices, empty and over-capacity tables are refused instead of panicking.
    #[test]
    fn cd12_pattern_bounds_are_checked() {
        const NET_OUT_OF_RANGE: [Edge; 2] = [e(0, PinClass::P, 0), e(0, PinClass::P, 9)];
        const SLOT_OUT_OF_RANGE: [Edge; 2] = [e(0, PinClass::P, 0), e(5, PinClass::P, 1)];
        let mut bad = PATTERNS[0];
        bad.edges = &NET_OUT_OF_RANGE;
        assert!(!pattern_is_local(&bad));
        let mut bad = PATTERNS[0];
        bad.edges = &SLOT_OUT_OF_RANGE;
        assert!(!pattern_is_local(&bad));
        let mut bad = PATTERNS[0];
        bad.slots = &[];
        assert!(!pattern_is_local(&bad));
        let mut bad = PATTERNS[0];
        bad.slots = &[PartKind::Resistor; 4];
        assert!(!pattern_is_local(&bad));
        let mut bad = PATTERNS[0];
        bad.nets = &[NetRule::Internal; 5];
        assert!(!pattern_is_local(&bad));
        let mut bad = PATTERNS[0];
        bad.check = Check::TwoResistorPins { net: 7 };
        assert!(!pattern_is_local(&bad));
    }

    /// Each pattern's position in the library matches its kind's output order.
    #[test]
    fn patterns_are_in_kind_order() {
        let kinds: Vec<_> = PATTERNS.iter().map(|p| p.kind).collect();
        assert_eq!(kinds, StructureKind::ALL);
    }
}
