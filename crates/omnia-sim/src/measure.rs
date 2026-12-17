//! Deterministic waveform measurements. Undefined or invalid measurements return None.

use crate::{AcSample, Sample, Trace, TraceKind};

#[inline]
fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

fn finite(value: f64) -> Option<f64> {
    value.is_finite().then_some(value)
}

fn bounds(samples: &[Sample]) -> Option<(f64, f64)> {
    let first = samples.first()?;
    let mut low = first.y;
    let mut high = first.y;
    for sample in samples {
        finite(sample.t)?;
        finite(sample.y)?;
        low = low.min(sample.y);
        high = high.max(sample.y);
    }
    Some((low, high))
}

fn duration(samples: &[Sample]) -> Option<f64> {
    if samples.windows(2).any(|pair| pair[0].t > pair[1].t) {
        return None;
    }
    let span = finite(samples.last()?.t - samples.first()?.t)?;
    (span > 0.0).then_some(span)
}

/// Peak-to-peak amplitude.
pub fn vpp(samples: &[Sample]) -> Option<f64> {
    let (low, high) = bounds(samples)?;
    finite(high - low)
}

/// Time-weighted mean of the piecewise-linear trace.
pub fn vavg(samples: &[Sample]) -> Option<f64> {
    moment(samples, false)
}

/// Time-weighted RMS of the piecewise-linear trace.
pub fn vrms(samples: &[Sample]) -> Option<f64> {
    moment(samples, true)
}

/// Time-weighted AC-coupled RMS of the piecewise-linear trace (`sqrt(mean((y - vavg)^2))`),
/// with the DC mean subtracted. Distinct from [`vrms`], which includes the DC component.
pub fn ac_rms(samples: &[Sample]) -> Option<f64> {
    let (low, high) = bounds(samples)?;
    if samples.len() == 1 {
        return Some(0.0);
    }
    let span = duration(samples)?;
    if low == high {
        return Some(0.0);
    }
    let mean = vavg(samples)?;
    let scale = (low - mean).abs().max((high - mean).abs());
    if scale == 0.0 {
        return Some(0.0);
    }
    let mut total = 0.0;
    for pair in samples.windows(2) {
        let dt = pair[1].t - pair[0].t;
        if dt == 0.0 {
            continue;
        }
        let a = (pair[0].y - mean) / scale;
        let b = (pair[1].y - mean) / scale;
        total += (dt / span) * ((a * a + a * b + b * b) / 3.0);
    }
    let rms = total.clamp(0.0, 1.0).sqrt() * scale;
    finite(rms)
}

/// Summary metrics computed for a schematic probe trace (`SD4`, `SD11`, Item 9).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ProbeMetrics {
    /// Signed readout value: the DC operating point (for `OP`/`DC`) or the latest finite
    /// transient sample (for `TRAN`), negated when `reversed` is `true`.
    pub reading: Option<f64>,
    /// Peak-to-peak amplitude (`>= 0.0`): `Some(0.0)` for `OP`/`DC`, [`vpp`] for `TRAN`.
    /// Unchanged by probe reversal.
    pub peak_to_peak: Option<f64>,
    /// AC-coupled RMS with the DC mean subtracted (`>= 0.0`): `Some(0.0)` for `OP`/`DC`,
    /// [`ac_rms`] for `TRAN`. Unchanged by probe reversal.
    pub ac_rms: Option<f64>,
    /// DC component: the operating-point value for `OP`/`DC`, or [`vavg`] for `TRAN`, negated
    /// when `reversed` is `true`.
    pub dc_component: Option<f64>,
    /// Fundamental frequency in hertz from rising midpoint crossings when periodic (`TRAN`),
    /// else `None`. Unchanged by probe reversal.
    pub freq_hz: Option<f64>,
}

/// Summarizes a [`Trace`] into [`ProbeMetrics`].
///
/// When `reversed` is `true`, signed fields (`reading`, `dc_component`) are negated while
/// magnitude and frequency fields (`peak_to_peak`, `ac_rms`, `freq_hz`) stay non-negative and
/// unchanged. `Trace::Ac`, empty traces, and traces with non-finite samples return all `None`.
pub fn measure_probe_trace(trace: &Trace, reversed: bool) -> ProbeMetrics {
    match trace {
        Trace::Real(kind, samples) => measure_probe_samples(*kind, samples, reversed),
        Trace::Ac(_) => ProbeMetrics::default(),
    }
}

/// Summarizes a real-valued sample slice of [`TraceKind`] into [`ProbeMetrics`].
pub fn measure_probe_samples(kind: TraceKind, samples: &[Sample], reversed: bool) -> ProbeMetrics {
    let Some((low, high)) = bounds(samples) else {
        return ProbeMetrics::default();
    };
    let sign = if reversed { -1.0 } else { 1.0 };
    match kind {
        TraceKind::OperatingPoint | TraceKind::Dc => {
            let Some(last) = samples.last() else {
                return ProbeMetrics::default();
            };
            let signed = normalize_zero(sign * last.y);
            ProbeMetrics {
                reading: Some(signed),
                peak_to_peak: Some(0.0),
                ac_rms: Some(0.0),
                dc_component: Some(signed),
                freq_hz: None,
            }
        }
        TraceKind::Transient => {
            if samples.windows(2).any(|pair| pair[0].t > pair[1].t) {
                return ProbeMetrics::default();
            }
            let Some(last) = samples.last() else {
                return ProbeMetrics::default();
            };
            let reading = Some(normalize_zero(sign * last.y));
            let peak_to_peak = vpp(samples);
            let ac_rms_val = ac_rms(samples);
            let dc_component = vavg(samples).map(|v| normalize_zero(sign * v));
            let scale = low.abs().max(high.abs());
            let freq_hz = if peak_to_peak.is_some_and(|pp| pp > 1e-12 * scale) {
                freq(samples)
            } else {
                None
            };
            ProbeMetrics {
                reading,
                peak_to_peak,
                ac_rms: ac_rms_val,
                dc_component,
                freq_hz,
            }
        }
    }
}

fn moment(samples: &[Sample], squared: bool) -> Option<f64> {
    let (low, high) = bounds(samples)?;
    if samples.len() == 1 {
        return Some(if squared { low.abs() } else { low });
    }
    let span = duration(samples)?;
    let scale = low.abs().max(high.abs());
    if scale == 0.0 {
        return Some(0.0);
    }
    let mut total = 0.0;
    for pair in samples.windows(2) {
        let dt = pair[1].t - pair[0].t;
        if dt == 0.0 {
            continue;
        }
        let a = pair[0].y / scale;
        let b = pair[1].y / scale;
        let mean = if squared {
            (a * a + a * b + b * b) / 3.0
        } else {
            a.midpoint(b)
        };
        total += dt / span * mean;
    }
    let normalized = if squared { total.sqrt() } else { total };
    finite(normalized.clamp(-1.0, 1.0) * scale)
}

fn fraction(a: f64, b: f64, level: f64) -> f64 {
    let span = b - a;
    if span.is_finite() {
        (level - a) / span
    } else {
        (level * 0.5 - a * 0.5) / (b * 0.5 - a * 0.5)
    }
}

fn crossing(a: Sample, b: Sample, level: f64) -> f64 {
    a.t + fraction(a.y, b.y, level) * (b.t - a.t)
}

fn rising(a: Sample, b: Sample, level: f64) -> bool {
    a.y < level && b.y >= level
}

/// Frequency in hertz from the mean spacing of rising midpoint crossings.
pub fn freq(samples: &[Sample]) -> Option<f64> {
    let (low, high) = bounds(samples)?;
    duration(samples)?;
    let level = low.midpoint(high);
    let mut crossings = samples
        .windows(2)
        .filter(|pair| rising(pair[0], pair[1], level))
        .map(|pair| crossing(pair[0], pair[1], level));
    let first = crossings.next()?;
    let second = crossings.next()?;
    let (count, last) = crossings.fold((1, second), |(count, _), t| (count + 1, t));
    finite(f64::from(count) / (last - first))
}

/// Fraction of the observed duration above the midpoint. Flat traces have no duty cycle.
pub fn duty(samples: &[Sample]) -> Option<f64> {
    let (low, high) = bounds(samples)?;
    let span = duration(samples)?;
    if low == high {
        return None;
    }
    let level = low.midpoint(high);
    let mut active = 0.0;
    for pair in samples.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        match (a.y > level, b.y > level) {
            (true, true) => active += b.t - a.t,
            (true, false) => active += crossing(a, b, level) - a.t,
            (false, true) => active += b.t - crossing(a, b, level),
            (false, false) => {}
        }
    }
    finite((active / span).clamp(0.0, 1.0))
}

/// First complete rising 10%-to-90% transition, in seconds.
pub fn rise_time(samples: &[Sample]) -> Option<f64> {
    let (low, high) = bounds(samples)?;
    duration(samples)?;
    let lower = low * 0.9 + high * 0.1;
    let upper = low * 0.1 + high * 0.9;
    if lower >= upper {
        return None;
    }
    let mut start = None;
    for pair in samples.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        if b.y < lower {
            start = None;
        } else if rising(a, b, lower) {
            start = Some(crossing(a, b, lower));
        }
        if rising(a, b, upper)
            && let Some(start) = start
        {
            return finite(crossing(a, b, upper) - start);
        }
    }
    None
}

fn valid_response(samples: &[AcSample]) -> bool {
    samples.iter().all(|s| {
        s.hz.is_finite()
            && s.hz > 0.0
            && s.magnitude.is_finite()
            && s.magnitude >= 0.0
            && s.phase_deg.is_finite()
    }) && samples.windows(2).all(|pair| pair[0].hz < pair[1].hz)
}

// Interpolate gain in decibels. A zero endpoint has no decibel value, so use
// linear gain on that interval.
fn gain_crossing(samples: &[AcSample], level: f64) -> Option<(AcSample, AcSample, f64)> {
    if level <= 0.0 || !valid_response(samples) {
        return None;
    }
    for pair in samples.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        if a.magnitude >= level && b.magnitude <= level && a.magnitude > b.magnitude {
            let weight = if b.magnitude > 0.0 && a.magnitude.ln() != b.magnitude.ln() {
                fraction(a.magnitude.ln(), b.magnitude.ln(), level.ln())
            } else {
                fraction(a.magnitude, b.magnitude, level)
            };
            return Some((a, b, weight));
        }
    }
    None
}

/// First descending half-power point relative to the first sweep sample.
/// This assumes a low-pass response whose sweep starts in the passband.
pub fn bandwidth_3db(samples: &[AcSample]) -> Option<f64> {
    let level = samples.first()?.magnitude * std::f64::consts::FRAC_1_SQRT_2;
    let (a, b, weight) = gain_crossing(samples, level)?;
    finite((a.hz.ln() * (1.0 - weight) + b.hz.ln() * weight).exp())
}

/// Phase margin in degrees in (-180, 180] at the first descending unity-gain crossing.
pub fn phase_margin(samples: &[AcSample]) -> Option<f64> {
    let (a, b, weight) = gain_crossing(samples, 1.0)?;
    let phase = finite(a.phase_deg * (1.0 - weight) + b.phase_deg * weight)?;
    let margin = 180.0 - (-phase).rem_euclid(360.0);
    // Rounding can yield exactly -180 at the open endpoint.
    Some(if margin == -180.0 { 180.0 } else { margin })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{SQRT_2, TAU};

    fn near(actual: Option<f64>, expected: f64, tolerance: f64) {
        let actual = actual.unwrap();
        assert!(
            (actual - expected).abs() < tolerance,
            "{actual} vs {expected}"
        );
    }

    #[test]
    fn s1_4_sine_measurements() {
        let samples: Vec<_> = (0..=4096)
            .map(|i| {
                let t = f64::from(i) / 4096.0;
                Sample {
                    t,
                    y: 2.0 + (4.0 * TAU * t).sin(),
                }
            })
            .collect();
        near(vpp(&samples), 2.0, 1e-12);
        near(vavg(&samples), 2.0, 1e-12);
        near(vrms(&samples), 4.5_f64.sqrt(), 2e-6);
        near(freq(&samples), 4.0, 1e-12);
        near(duty(&samples), 0.5, 1e-12);
    }

    #[test]
    fn s1_4_square_measurements() {
        let mut samples = vec![Sample { t: 0.0, y: 0.0 }];
        for i in 0..4 {
            let t = f64::from(i) + 0.125;
            let edge = 1e-7;
            samples.extend([
                Sample {
                    t: t - edge,
                    y: 0.0,
                },
                Sample {
                    t: t + edge,
                    y: 2.0,
                },
                Sample {
                    t: t + 0.25 - edge,
                    y: 2.0,
                },
                Sample {
                    t: t + 0.25 + edge,
                    y: 0.0,
                },
            ]);
        }
        samples.push(Sample { t: 4.0, y: 0.0 });
        near(vpp(&samples), 2.0, 1e-12);
        near(freq(&samples), 1.0, 1e-12);
        near(duty(&samples), 0.25, 1e-12);
        near(vavg(&samples), 0.5, 1e-12);
        near(vrms(&samples), 1.0, 2e-7);
    }

    #[test]
    fn s1_4_rc_step_and_frequency_response() {
        let samples: Vec<_> = (0..=20000)
            .map(|i| {
                let t = f64::from(i) / 1000.0;
                Sample {
                    t,
                    y: -(-t).exp_m1(),
                }
            })
            .collect();
        near(rise_time(&samples), 9_f64.ln(), 2e-7);
        let response: Vec<_> = (0..=1200)
            .map(|i| {
                let hz = 10_f64.powf(-4.0 + f64::from(i) / 200.0);
                AcSample {
                    hz,
                    magnitude: SQRT_2 / 1.0_f64.hypot(hz),
                    phase_deg: -hz.atan().to_degrees(),
                }
            })
            .collect();
        near(bandwidth_3db(&response), 1.0, 2e-8);
        near(phase_margin(&response), 135.0, 1e-10);
        for offset in [-360.0, 360.0] {
            let shifted: Vec<_> = response
                .iter()
                .map(|sample| AcSample {
                    phase_deg: sample.phase_deg + offset,
                    ..*sample
                })
                .collect();
            near(phase_margin(&shifted), 135.0, 1e-10);
        }
        let inverting = [
            AcSample {
                hz: 1.0,
                magnitude: 2.0,
                phase_deg: 180.0,
            },
            AcSample {
                hz: 2.0,
                magnitude: 1.0,
                phase_deg: 90.0,
            },
            AcSample {
                hz: 4.0,
                magnitude: 0.5,
                phase_deg: 45.0,
            },
        ];
        near(phase_margin(&inverting), -90.0, 1e-10);
    }

    #[test]
    fn s1_4_duplicate_breakpoints() {
        let samples = [
            Sample { t: 0.0, y: 0.0 },
            Sample { t: 1.0, y: 0.0 },
            Sample { t: 1.0, y: 2.0 },
            Sample { t: 2.0, y: 2.0 },
            Sample { t: 2.0, y: 0.0 },
            Sample { t: 3.0, y: 0.0 },
            Sample { t: 3.0, y: 2.0 },
            Sample { t: 4.0, y: 2.0 },
        ];
        near(vavg(&samples), 1.0, 1e-12);
        near(vrms(&samples), 2.0_f64.sqrt(), 1e-12);
        near(freq(&samples), 0.5, 1e-12);
        near(duty(&samples), 0.5, 1e-12);
        near(rise_time(&samples), 0.0, 1e-12);
        assert_eq!(vavg(&samples[1..3]), None);
    }

    #[test]
    fn s1_4_measurement_edge_cases() {
        let flat = [Sample { t: 0.0, y: -2.0 }, Sample { t: 1.0, y: -2.0 }];
        assert_eq!(vpp(&flat), Some(0.0));
        assert_eq!(vavg(&flat), Some(-2.0));
        assert_eq!(vrms(&flat), Some(2.0));
        assert_eq!(freq(&flat), None);
        assert_eq!(duty(&flat), None);
        assert_eq!(rise_time(&flat), None);
        assert_eq!(freq(&flat[..1]), None);
        assert_eq!(vpp(&[]), None);
        assert_eq!(
            vrms(&[Sample {
                t: 0.0,
                y: f64::NAN
            }]),
            None
        );
        assert_eq!(
            vavg(&[Sample {
                t: f64::INFINITY,
                y: 0.0
            }]),
            None
        );
        let flat_ac = [
            AcSample {
                hz: 1.0,
                magnitude: 2.0,
                phase_deg: 0.0,
            },
            AcSample {
                hz: 2.0,
                magnitude: 2.0,
                phase_deg: 0.0,
            },
        ];
        assert_eq!(bandwidth_3db(&flat_ac), None);
        assert_eq!(phase_margin(&flat_ac), None);
        assert_eq!(
            phase_margin(&[
                AcSample {
                    phase_deg: f64::NAN,
                    ..flat_ac[0]
                },
                flat_ac[1]
            ]),
            None
        );
        assert_eq!(
            rise_time(&[Sample { t: 0.0, y: 1.0 }, Sample { t: 1.0, y: 0.0 }]),
            None
        );
    }

    #[test]
    fn s5_2_probe_metrics_dc_and_ac_offset_sine() {
        // Steady DC across OP, DC (including downward sweep), and TRAN: peak-to-peak == 0,
        // ac_rms == 0, freq == None; reversal negates signed values and normalizes -0.0.
        let i_loop = 6.0 / (390.0 + 560.0 + 1200.0);
        let op_trace = Trace::Real(
            TraceKind::OperatingPoint,
            vec![Sample { t: 0.0, y: i_loop }],
        );
        let m_op = measure_probe_trace(&op_trace, false);
        assert_eq!(m_op.reading, Some(i_loop));
        assert_eq!(m_op.dc_component, Some(i_loop));
        assert_eq!(m_op.peak_to_peak, Some(0.0));
        assert_eq!(m_op.ac_rms, Some(0.0));
        assert_eq!(m_op.freq_hz, None);

        let m_op_rev = measure_probe_trace(&op_trace, true);
        assert_eq!(m_op_rev.reading, Some(-i_loop));
        assert_eq!(m_op_rev.dc_component, Some(-i_loop));
        assert_eq!(m_op_rev.peak_to_peak, Some(0.0));
        assert_eq!(m_op_rev.ac_rms, Some(0.0));
        assert_eq!(m_op_rev.freq_hz, None);

        let dc_down = Trace::Real(
            TraceKind::Dc,
            vec![Sample { t: 5.0, y: 2.5e-3 }, Sample { t: 0.0, y: 0.0 }],
        );
        let m_dc = measure_probe_trace(&dc_down, true);
        assert_eq!(m_dc.reading, Some(0.0));
        assert_eq!(m_dc.reading.unwrap().to_bits(), 0.0_f64.to_bits());
        assert_eq!(m_dc.dc_component, Some(0.0));
        assert_eq!(m_dc.peak_to_peak, Some(0.0));
        assert_eq!(m_dc.ac_rms, Some(0.0));
        assert_eq!(m_dc.freq_hz, None);

        let steady_tran = Trace::Real(
            TraceKind::Transient,
            vec![
                Sample { t: 0.0, y: i_loop },
                Sample { t: 1e-3, y: i_loop },
                Sample { t: 2e-3, y: i_loop },
            ],
        );
        let m_steady = measure_probe_trace(&steady_tran, false);
        assert_eq!(m_steady.reading, Some(i_loop));
        assert_eq!(m_steady.dc_component, Some(i_loop));
        assert_eq!(m_steady.peak_to_peak, Some(0.0));
        assert_eq!(m_steady.ac_rms, Some(0.0));
        assert_eq!(m_steady.freq_hz, None);

        // Even 1-ULP solver jitter on a steady DC transient must not report a spurious frequency.
        let jitter_tran = vec![
            Sample { t: 0.0, y: i_loop },
            Sample {
                t: 1e-3,
                y: f64::from_bits(i_loop.to_bits() + 1),
            },
            Sample { t: 2e-3, y: i_loop },
            Sample {
                t: 3e-3,
                y: f64::from_bits(i_loop.to_bits() + 1),
            },
        ];
        let m_jitter = measure_probe_samples(TraceKind::Transient, &jitter_tran, false);
        assert_eq!(m_jitter.freq_hz, None);

        // AC sine with DC offset: 3 V + 2 V * sin(2π * 1 kHz * t) over 5 cycles (0..5 ms).
        let samples: Vec<_> = (0..=5000)
            .map(|i| {
                let t = f64::from(i) * 1e-6;
                Sample {
                    t,
                    y: 3.0 + 2.0 * (1000.0 * TAU * t).sin(),
                }
            })
            .collect();
        let tran = Trace::Real(TraceKind::Transient, samples.clone());
        let m_fwd = measure_probe_trace(&tran, false);
        near(m_fwd.dc_component, 3.0, 1e-9);
        near(m_fwd.peak_to_peak, 4.0, 1e-4);
        // AC RMS excludes the DC component: 2 / sqrt(2) ≈ 1.41421356, NOT sqrt(9 + 2) ≈ 3.3166!
        near(m_fwd.ac_rms, SQRT_2, 1e-5);
        near(vrms(&samples), 11.0_f64.sqrt(), 1e-5);
        near(m_fwd.freq_hz, 1000.0, 1e-6);
        near(m_fwd.reading, 3.0, 1e-9);

        let m_rev = measure_probe_trace(&tran, true);
        near(m_rev.dc_component, -3.0, 1e-9);
        near(m_rev.reading, -3.0, 1e-9);
        assert_eq!(m_rev.peak_to_peak, m_fwd.peak_to_peak);
        assert_eq!(m_rev.ac_rms, m_fwd.ac_rms);
        assert_eq!(m_rev.freq_hz, m_fwd.freq_hz);

        // AC sweep, empty, single-point, decreasing-t, and non-finite traces.
        let ac_trace = Trace::Ac(vec![AcSample {
            hz: 1000.0,
            magnitude: 1.0,
            phase_deg: 0.0,
        }]);
        assert_eq!(
            measure_probe_trace(&ac_trace, false),
            ProbeMetrics::default()
        );
        assert_eq!(
            measure_probe_samples(TraceKind::Transient, &[], false),
            ProbeMetrics::default()
        );
        assert_eq!(
            measure_probe_samples(TraceKind::OperatingPoint, &[], false),
            ProbeMetrics::default()
        );
        assert_eq!(
            measure_probe_samples(TraceKind::Transient, &[Sample { t: 0.0, y: 1.25 }], true),
            ProbeMetrics {
                reading: Some(-1.25),
                peak_to_peak: Some(0.0),
                ac_rms: Some(0.0),
                dc_component: Some(-1.25),
                freq_hz: None,
            }
        );
        assert_eq!(
            measure_probe_samples(
                TraceKind::Transient,
                &[Sample { t: 1.0, y: 1.0 }, Sample { t: 0.5, y: 2.0 }],
                false
            ),
            ProbeMetrics::default()
        );
        assert_eq!(
            measure_probe_samples(
                TraceKind::Transient,
                &[Sample {
                    t: 0.0,
                    y: f64::NAN
                }],
                false
            ),
            ProbeMetrics::default()
        );
    }
}
