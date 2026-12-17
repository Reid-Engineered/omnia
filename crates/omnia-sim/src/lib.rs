//! GPUI-independent circuit simulation core (`omnia-sim`, `S1.2`).
//!
//! Lowers an [`omnia_doc::Doc`] snapshot paired with state-matched [`omnia_circuit::Bindings`]
//! into a deterministic [`CircuitIr`], a complete many-to-many [`SourceMap`], and a plain-number
//! SPICE netlist (`SD3`, `SD7`, `SD10`, `SINV1`, `SINV2`, `SINV6`, `SINV12`).
//!
//! Reads embedded definitions and typed parameters exclusively through `omnia-doc`'s public
//! queries (`Doc::part_def`, `Doc::part_def_id`, `Doc::part_params`, `Doc::resolved_param`),
//! never parses `Part::value` into a model or numeric value (`XD2`, `XD3`), and carries zero
//! runtime dependency on GPUI, `omnia-app`, `omnia-agent`, or `omnia-parts` (`SINV1`, `XD8`).

use std::{collections::BTreeMap, fmt};

use omnia_doc::{DocLineage, NetId, PartId};

pub mod binding;
pub mod engine;
pub mod erc;
pub mod error;
pub mod ir;
pub mod measure;
pub mod netlist;
pub mod results;
pub mod ring;

pub use binding::{
    SourceAc, SourceSpec, SourceWaveform, SupplyStatus, classify_supply_status, fold_ascii_name,
};
pub use engine::{EngineKind, SimEngine, SimRunHandle, SimState};
pub use erc::{
    ErcCode, ErcDiagnostic, ErcSeverity, blocks_run, run_erc, run_erc_with_options,
    validate_probes, validate_probes_with_options,
};
pub use error::{SimError, SimNodeDiagnostic, SimPhase};
pub use ir::{
    CircuitIr, DeckSymbolKind, Device, DeviceIdx, DeviceKind, DeviceOrigin, EmbeddedDeck,
    LowerError, LoweredAnalysis, LoweredAnalysisKind, NodeId, ResolvedProbe, ResolvedProbeTarget,
    SourceMap, SwitchModel,
};
pub use netlist::{
    EmitError, emit_netlist, emit_netlist_with, format_finite_number, format_spice_number,
};
pub use results::{AcSample, SimResult, Trace, TraceKind};
pub use ring::{Sample, SampleRing, SampleRingConsumer, SampleRingProducer};

/// `SK3`: default SPICE nominal and operating temperature (`27.0 °C`, `300.15 K`).
pub const DEFAULT_TEMP_C: f64 = 27.0;

/// `SK12`: maximum solver nodes per circuit (guarding both engines and IPC framing).
pub const MAX_NODES: usize = 65_535;

/// `SK12`: maximum lowered devices per circuit.
pub const MAX_DEVICES: usize = 65_535;

/// `SK12`: maximum live probe channels per run.
pub const MAX_PROBES: usize = 64;

/// `SD10`: DC test current (in amperes) injected by `XMM1` in [`MultimeterFunction::Resistance`]
/// mode (exiting `+` into the DUT and returning to `-`).
pub const OHMMETER_TEST_CURRENT_A: f64 = 1e-4;

/// `SD10`: Parallel bleed resistance (in ohms) across `XMM1` `+`/`-` in
/// [`MultimeterFunction::Resistance`] mode so open circuits remain well-conditioned.
pub const OHMMETER_BLEED_OHM: f64 = 1e9;

/// `SD10`: High-impedance DC reference bleed (in ohms) from `XMM1` `-` to node `0` in
/// [`MultimeterFunction::Resistance`] mode when `-` is not reference ground, ensuring isolated
/// passive islands have a finite DC reference without perturbing grounded networks beyond `SK4`.
pub const OHMMETER_REF_BLEED_OHM: f64 = 1e11;

/// `SD10`: Minimum fraction of [`OHMMETER_TEST_CURRENT_A`] flowing through the DUT before
/// [`ohmmeter_resistance_from_voltage`] reports open-circuit overload (`f64::INFINITY` → `OL Ω`).
pub const OHMMETER_OPEN_CURRENT_RATIO: f64 = 1e-2;

/// Electrical measurement function for an on-sheet `XMM` multimeter (`SD4`, `SD10`, `SQ5`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MultimeterFunction {
    /// High-impedance voltmeter: `SQ5` `input_resistance` to ground per non-ground terminal, or
    /// ideal open when `ideal_open = true`.
    #[default]
    Voltage,
    /// Zero-volt DC ammeter (`SD10`): `V = 0` sense source from `+` (pin 0) to `-` (pin 1),
    /// exposing branch current positive from `+` into `-`.
    Current,
    /// Two-terminal DC ohmmeter (`SD10`): [`OHMMETER_TEST_CURRENT_A`] test current on a
    /// de-energized circuit with [`OHMMETER_BLEED_OHM`] parallel bleed.
    Resistance,
}

/// Per-run electrical configuration passed to [`CircuitIr::lower_with_options`],
/// [`run_erc_with_options`], and [`validate_probes_with_options`] (`SD10`, `SINV3`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LowerOptions {
    /// Electrical measurement function overrides for placed `Instrument-Omnia-XMM` parts.
    /// Parts absent from the map default to [`MultimeterFunction::Voltage`].
    pub multimeter_functions: BTreeMap<PartId, MultimeterFunction>,
}

impl LowerOptions {
    /// Returns the configured [`MultimeterFunction`] for `part`, defaulting to
    /// [`MultimeterFunction::Voltage`].
    #[inline]
    pub fn multimeter_function(&self, part: PartId) -> MultimeterFunction {
        self.multimeter_functions
            .get(&part)
            .copied()
            .unwrap_or(MultimeterFunction::Voltage)
    }
}

/// Converts a measured differential terminal voltage `V(+) - V(-)` from an
/// [`MultimeterFunction::Resistance`] solve into resistance in ohms, backing out the parallel
/// [`OHMMETER_BLEED_OHM`] bleed and reporting `f64::INFINITY` (`OL Ω`) for open circuits (`SD10`).
pub fn ohmmeter_resistance_from_voltage(v_diff: f64) -> Option<f64> {
    if !v_diff.is_finite() {
        return None;
    }
    let v = v_diff.abs();
    let i_dut = OHMMETER_TEST_CURRENT_A - v / OHMMETER_BLEED_OHM;
    if i_dut <= OHMMETER_OPEN_CURRENT_RATIO * OHMMETER_TEST_CURRENT_A {
        Some(f64::INFINITY)
    } else {
        Some(v / i_dut)
    }
}

/// SPICE solver tolerance and temperature options (`SK2`, `SK3`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SolverOptions {
    pub reltol: f64,
    pub abstol: f64,
    pub vntol: f64,
    pub itl1: u32,
    pub temp_c: f64,
}

impl SolverOptions {
    /// `SK2` / `SK3` interactive defaults passed identically to both engines.
    pub const INTERACTIVE: Self = Self {
        reltol: 1e-3,
        abstol: 1e-12,
        vntol: 1e-6,
        itl1: 100,
        temp_c: DEFAULT_TEMP_C,
    };

    /// `SK2` / `SK3` tightened differential-oracle tolerances (`SB7`, 100× tighter than `SK5`).
    pub const DIFFERENTIAL: Self = Self {
        reltol: 1e-6,
        abstol: 1e-13,
        vntol: 1e-7,
        itl1: 100,
        temp_c: DEFAULT_TEMP_C,
    };

    /// Validates all solver tolerances, iteration limit, and temperature (`SK2`, `SK3`).
    pub fn validate(&self) -> Result<(), EmitError> {
        if !self.reltol.is_finite() || self.reltol <= 0.0 {
            return Err(EmitError::InvalidSolverOption {
                option: "reltol",
                reason: format!("must be finite and > 0, got {}", self.reltol),
            });
        }
        if !self.abstol.is_finite() || self.abstol <= 0.0 {
            return Err(EmitError::InvalidSolverOption {
                option: "abstol",
                reason: format!("must be finite and > 0, got {}", self.abstol),
            });
        }
        if !self.vntol.is_finite() || self.vntol <= 0.0 {
            return Err(EmitError::InvalidSolverOption {
                option: "vntol",
                reason: format!("must be finite and > 0, got {}", self.vntol),
            });
        }
        if self.itl1 == 0 {
            return Err(EmitError::InvalidSolverOption {
                option: "itl1",
                reason: "must be >= 1, got 0".to_owned(),
            });
        }
        if !self.temp_c.is_finite() || self.temp_c <= -273.15 {
            return Err(EmitError::InvalidSolverOption {
                option: "temp_c",
                reason: format!("must be finite and > -273.15 C, got {}", self.temp_c),
            });
        }
        Ok(())
    }
}

impl Default for SolverOptions {
    fn default() -> Self {
        Self::INTERACTIVE
    }
}

/// Error returned when supplied [`omnia_circuit::Bindings`] do not match the document's
/// `(lineage, revision)` state (`CD18`, `SD7`, `SD8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StaleBindings {
    pub bindings_lineage: DocLineage,
    pub bindings_revision: u64,
    pub doc_lineage: DocLineage,
    pub doc_revision: u64,
}

impl fmt::Display for StaleBindings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.bindings_lineage != self.doc_lineage {
            write!(
                f,
                "stale circuit bindings: document lineage mismatch \
                 (bindings revision {}, doc revision {})",
                self.bindings_revision, self.doc_revision
            )
        } else {
            write!(
                f,
                "stale circuit bindings: bindings are at revision {}, document is at revision {}",
                self.bindings_revision, self.doc_revision
            )
        }
    }
}

impl std::error::Error for StaleBindings {}

/// Frequency-sweep scale for [`Analysis::Ac`] (`SD2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AcSweep {
    /// Logarithmic sweep specified in points per decade (`dec`).
    Dec,
    /// Logarithmic sweep specified in points per octave (`oct`).
    Oct,
    /// Linear sweep specified in total points (`lin`).
    Lin,
}

impl AcSweep {
    /// Lowercase SPICE `.ac` keyword.
    #[inline]
    pub const fn spice_keyword(self) -> &'static str {
        match self {
            Self::Dec => "dec",
            Self::Oct => "oct",
            Self::Lin => "lin",
        }
    }
}

/// Analog simulation analysis specification (`SD2`, plan section 10).
#[derive(Debug, Clone, PartialEq)]
pub enum Analysis {
    /// DC operating point (`.op`).
    Op,
    /// Time-domain transient analysis (`.tran`).
    Tran {
        step_s: f64,
        stop_s: f64,
        start_s: f64,
        max_step_s: Option<f64>,
        uic: bool,
    },
    /// Small-signal AC frequency sweep (`.ac`).
    Ac {
        sweep: AcSweep,
        points: u32,
        f_start_hz: f64,
        f_stop_hz: f64,
    },
    /// Single-source DC transfer sweep (`.dc`, v1 contract matching `RIS-C`).
    Dc {
        source: PartId,
        start: f64,
        stop: f64,
        step: f64,
    },
}

/// Signal observed by one [`ProbeSpec`] channel (`SD2`, `SD10`, `SD14`, `STC-erc-03`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProbeTarget {
    /// Single-ended voltage `V(net)` referenced to ground, identifying the net by label or rail
    /// name (or `"0"` for reference ground).
    NetVoltage { net: String },
    /// Differential voltage `V(pos) - V(neg)` between two named nets.
    DiffVoltage { pos: String, neg: String },
    /// Single-ended voltage on a net identified by its live [`NetId`] at the lowered revision.
    NetIdVoltage { net: NetId },
    /// Differential voltage `V(pos) - V(neg)` between two nets identified by their live
    /// [`NetId`]s (`None` denotes reference ground `"0"`).
    DiffNetIdVoltage {
        pos: Option<NetId>,
        neg: Option<NetId>,
    },
    /// Branch current `I(source)` through a voltage source, rail source, or current-mode `XMM`
    /// ammeter owned by `part`.
    BranchCurrent { part: PartId },
    /// Component-pin current entering `part` at stored pin index `pin` (`SD10`), negated when
    /// `reversed` is `true` (representing current leaving `part` at `pin`).
    PinCurrent {
        part: PartId,
        pin: u32,
        reversed: bool,
    },
}

/// Named signal channel requested for a simulation run (`SK12`, `STC-erc-03`, `S1.2`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProbeSpec {
    pub name: String,
    pub target: ProbeTarget,
}

impl ProbeSpec {
    /// Probes the single-ended voltage of the named net referenced to ground.
    pub fn net_voltage(name: impl Into<String>, net: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            target: ProbeTarget::NetVoltage { net: net.into() },
        }
    }

    /// Probes the differential voltage `V(pos) - V(neg)` between two named nets.
    pub fn diff_voltage(
        name: impl Into<String>,
        pos: impl Into<String>,
        neg: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            target: ProbeTarget::DiffVoltage {
                pos: pos.into(),
                neg: neg.into(),
            },
        }
    }

    /// Probes the single-ended voltage of a net by its live [`NetId`].
    pub fn net_id_voltage(name: impl Into<String>, net: NetId) -> Self {
        Self {
            name: name.into(),
            target: ProbeTarget::NetIdVoltage { net },
        }
    }

    /// Probes the differential voltage `V(pos) - V(neg)` using live [`NetId`]s (`None` denotes
    /// reference ground `"0"`).
    pub fn diff_net_id_voltage(
        name: impl Into<String>,
        pos: Option<NetId>,
        neg: Option<NetId>,
    ) -> Self {
        Self {
            name: name.into(),
            target: ProbeTarget::DiffNetIdVoltage { pos, neg },
        }
    }

    /// Probes the branch current through a voltage source owned by `part`.
    pub fn branch_current(name: impl Into<String>, part: PartId) -> Self {
        Self {
            name: name.into(),
            target: ProbeTarget::BranchCurrent { part },
        }
    }

    /// Probes the current entering `part` at stored pin index `pin` (`reversed = true` negates
    /// the reading to report current leaving `part` at `pin`).
    pub fn pin_current(name: impl Into<String>, part: PartId, pin: u32, reversed: bool) -> Self {
        Self {
            name: name.into(),
            target: ProbeTarget::PinCurrent {
                part,
                pin,
                reversed,
            },
        }
    }
}
