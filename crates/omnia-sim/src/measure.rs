//! Deterministic waveform measurements. Undefined or invalid measurements return None.

use crate::{AcSample, Sample};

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
}
