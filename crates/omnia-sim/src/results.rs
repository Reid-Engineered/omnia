//! Bounded stored simulation results (SK7, SD11).

use omnia_doc::DocLineage;

use crate::{CircuitIr, MAX_PROBES, Sample, SimError};

pub const MAX_TRACE_POINTS: usize = 2_000_000;
pub const MAX_TRACE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_RESULT_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AcSample {
    pub hz: f64,
    pub magnitude: f64,
    /// Unwrapped phase in degrees.
    pub phase_deg: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceKind {
    OperatingPoint,
    Dc,
    Transient,
}

#[derive(Debug)]
pub enum Trace {
    Real(TraceKind, Box<[Sample]>),
    Ac(Box<[AcSample]>),
}

#[derive(Debug)]
struct NamedTrace {
    name: Box<str>,
    trace: Trace,
}

#[derive(Debug)]
pub struct SimResult {
    lineage: DocLineage,
    revision: u64,
    traces: Vec<NamedTrace>,
    stored_bytes: usize,
}

impl SimResult {
    pub fn new(ir: &CircuitIr) -> Self {
        Self {
            lineage: ir.lineage(),
            revision: ir.revision(),
            traces: Vec::with_capacity(MAX_PROBES),
            stored_bytes: size_of::<Self>() + MAX_PROBES * size_of::<NamedTrace>(),
        }
    }

    pub fn lineage(&self) -> DocLineage {
        self.lineage
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn stored_bytes(&self) -> usize {
        self.stored_bytes
    }

    pub fn trace(&self, name: &str) -> Result<&Trace, SimError> {
        self.traces
            .iter()
            .find(|entry| &*entry.name == name)
            .map(|entry| &entry.trace)
            .ok_or_else(|| SimError::MissingSignal {
                name: name.to_owned(),
            })
    }

    /// Stores a real-valued trace after checking both SK7 limits.
    pub fn store_real(
        &mut self,
        name: &str,
        kind: TraceKind,
        samples: &[Sample],
    ) -> Result<(), SimError> {
        self.store(name, samples, |samples| Trace::Real(kind, samples))
    }

    /// Stores a frequency response after checking both SK7 limits.
    pub fn store_ac(&mut self, name: &str, samples: &[AcSample]) -> Result<(), SimError> {
        self.store(name, samples, Trace::Ac)
    }

    fn store<T: Copy>(
        &mut self,
        name: &str,
        samples: &[T],
        trace: impl FnOnce(Box<[T]>) -> Trace,
    ) -> Result<(), SimError> {
        if self.traces.iter().any(|entry| &*entry.name == name) {
            return Err(SimError::InvalidRequest("Duplicate result signal name"));
        }
        let sample_bytes = size_of_val(samples);
        if samples.len() > MAX_TRACE_POINTS
            || sample_bytes > MAX_TRACE_BYTES
            || self.traces.len() == MAX_PROBES
            || sample_bytes.saturating_add(name.len()) > MAX_RESULT_BYTES - self.stored_bytes
        {
            return Err(SimError::ResultCapReached);
        }
        self.traces.push(NamedTrace {
            name: name.into(),
            trace: trace(samples.into()),
        });
        self.stored_bytes += sample_bytes + name.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Analysis;
    use omnia_circuit::Circuit;
    use omnia_doc::Doc;
    use omnia_symbols::SymbolLibrary;

    #[test]
    fn sk7_rejects_trace_and_run_overflow_without_mutation() {
        let doc = Doc::new();
        let state = (doc.lineage(), doc.revision());
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let (ir, _) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[]).unwrap();
        let mut result = SimResult::new(&ir);
        assert_eq!((result.lineage(), result.revision()), state);

        let mut real = vec![Sample::default(); MAX_TRACE_POINTS + 1];
        assert_eq!(
            result.store_real("large", TraceKind::Transient, &real),
            Err(SimError::ResultCapReached)
        );
        real.pop();
        for name in ["a", "b", "c", "d"] {
            result
                .store_real(name, TraceKind::Transient, &real)
                .unwrap();
        }
        let remaining = MAX_RESULT_BYTES - result.stored_bytes();
        let ac = vec![
            AcSample {
                hz: 1.0,
                magnitude: 1.0,
                phase_deg: 0.0
            };
            MAX_TRACE_BYTES / size_of::<AcSample>() + 1
        ];
        assert_eq!(
            result.store_ac("large", &ac),
            Err(SimError::ResultCapReached)
        );
        assert_eq!(
            result.store_ac("large", &ac[..remaining / size_of::<AcSample>() + 1]),
            Err(SimError::ResultCapReached)
        );
        assert!(matches!(
            result.trace("large"),
            Err(SimError::MissingSignal { .. })
        ));
        assert_eq!(result.stored_bytes(), MAX_RESULT_BYTES - remaining);
        assert_eq!((doc.lineage(), doc.revision()), state);
    }
}
