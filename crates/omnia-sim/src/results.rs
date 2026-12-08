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
    Real(TraceKind, Vec<Sample>),
    Ac(Vec<AcSample>),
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

    pub fn is_empty(&self) -> bool {
        self.traces.is_empty()
    }

    pub fn trace_names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.traces.iter().map(|entry| &*entry.name)
    }

    pub fn traces(&self) -> impl ExactSizeIterator<Item = (&str, &Trace)> {
        self.traces.iter().map(|entry| (&*entry.name, &entry.trace))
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

    /// Appends a point to a real trace. Use an empty slice with `store_real` to start one.
    pub fn append_real(&mut self, name: &str, sample: Sample) -> Result<(), SimError> {
        self.append(name, sample, |trace| match trace {
            Trace::Real(_, samples) => Some(samples),
            Trace::Ac(_) => None,
        })
    }

    /// Appends a point to an AC trace. Use an empty slice with `store_ac` to start one.
    pub fn append_ac(&mut self, name: &str, sample: AcSample) -> Result<(), SimError> {
        self.append(name, sample, |trace| match trace {
            Trace::Ac(samples) => Some(samples),
            Trace::Real(..) => None,
        })
    }

    fn append<T>(
        &mut self,
        name: &str,
        sample: T,
        select: impl FnOnce(&mut Trace) -> Option<&mut Vec<T>>,
    ) -> Result<(), SimError> {
        let entry = self
            .traces
            .iter_mut()
            .find(|entry| &*entry.name == name)
            .ok_or_else(|| SimError::MissingSignal {
                name: name.to_owned(),
            })?;
        let samples = select(&mut entry.trace).ok_or(SimError::InvalidRequest(
            "Sample type does not match the trace",
        ))?;
        let capacity = samples.capacity();
        if samples.len() == capacity {
            let sample_bytes = size_of::<T>();
            let max_capacity = MAX_TRACE_POINTS
                .min(MAX_TRACE_BYTES / sample_bytes)
                .min(capacity + (MAX_RESULT_BYTES - self.stored_bytes) / sample_bytes);
            if capacity == max_capacity {
                return Err(SimError::ResultCapReached);
            }
            let target = (2 * capacity).max(1).min(max_capacity);
            samples.reserve_exact(target - capacity);
            self.stored_bytes += (samples.capacity() - capacity) * sample_bytes;
        }
        samples.push(sample);
        Ok(())
    }

    fn store<T: Copy>(
        &mut self,
        name: &str,
        samples: &[T],
        trace: impl FnOnce(Vec<T>) -> Trace,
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

        result
            .store_real("stream", TraceKind::Transient, &[])
            .unwrap();
        for i in 0..17 {
            result
                .append_real(
                    "stream",
                    Sample {
                        t: f64::from(i),
                        y: 0.0,
                    },
                )
                .unwrap();
        }
        let Trace::Real(_, samples) = result.trace("stream").unwrap() else {
            panic!("expected real trace")
        };
        assert_eq!(samples.len(), 17);
        assert_eq!(samples[16].t, 16.0);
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
        assert_eq!(
            result.append_real("a", Sample::default()),
            Err(SimError::ResultCapReached)
        );
        result.store_ac("ac", &[]).unwrap();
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
        for &point in &ac[..remaining / size_of::<AcSample>()] {
            result.append_ac("ac", point).unwrap();
        }
        let filled = result.stored_bytes();
        assert_eq!(
            result.append_ac("ac", ac[0]),
            Err(SimError::ResultCapReached)
        );
        assert_eq!(result.stored_bytes(), filled);
        assert!(matches!(
            result.append_ac("stream", ac[0]),
            Err(SimError::InvalidRequest(_))
        ));
        assert_eq!((doc.lineage(), doc.revision()), state);
    }
}
