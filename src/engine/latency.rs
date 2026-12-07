//! Recording latency: loopback calibration and take placement.
//!
//! A sound the engine writes at song frame `f` is heard, played along to,
//! and the performance arrives back in the engine's input at `f + L`, where
//! `L` is the full round trip (output buffering + DAC + ADC + input
//! buffering, including Soniclaw's duplex bridge). Recorded takes are moved
//! `L` frames earlier so they line up with what the player heard.
//!
//! `L` is measured with a loopback (output cabled to input): the engine plays
//! [`CLICKS`] short bursts while capturing the input, and
//! [`measure_latency`] cross-correlates each burst with what came back.

/// Number of calibration bursts.
pub const CLICKS: usize = 6;
/// Seconds between bursts.
pub const SPACING_SECS: f64 = 0.35;
/// Longest round trip the calibration looks for.
pub const MAX_LATENCY_SECS: f64 = 0.25;

/// Frames between bursts at `sample_rate`.
pub fn spacing(sample_rate: f64) -> usize {
    (SPACING_SECS * sample_rate).round() as usize
}

/// Total frames the calibration runs for (bursts plus room for the last echo).
pub fn duration(sample_rate: f64) -> usize {
    spacing(sample_rate) * CLICKS
        + (MAX_LATENCY_SECS * sample_rate) as usize
        + template(sample_rate).len()
}

/// The calibration burst: six cycles of 3 kHz under a Hann window, −6 dBFS.
/// Short and band-limited, so converters pass it cleanly and it correlates
/// to a sharp peak.
pub fn template(sample_rate: f64) -> Vec<f32> {
    let f = 3000.0;
    let len = ((6.0 / f) * sample_rate).round().max(8.0) as usize;
    (0..len)
        .map(|i| {
            let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (len - 1) as f64).cos();
            (0.5 * w * (std::f64::consts::TAU * f * i as f64 / sample_rate).sin()) as f32
        })
        .collect()
}

/// Find the round-trip latency in frames from a calibration capture.
///
/// `input` starts at the frame the first burst was written. Each burst is
/// searched for in a window after it; a burst counts if its normalised
/// correlation is above 0.6 (either polarity — some interfaces invert).
/// Needs at least four bursts that agree within two frames.
pub fn measure_latency(input: &[f32], sample_rate: f64) -> Result<u32, String> {
    let t = template(sample_rate);
    let tn: f64 = t.iter().map(|x| (*x as f64).powi(2)).sum::<f64>().sqrt();
    let gap = spacing(sample_rate);
    let max = (MAX_LATENCY_SECS * sample_rate) as usize;
    let mut lags = Vec::new();
    for k in 0..CLICKS {
        let base = k * gap;
        let (mut best, mut best_lag) = (0.0f64, 0usize);
        for lag in 0..max {
            let s = base + lag;
            if s + t.len() > input.len() {
                break;
            }
            let seg = &input[s..s + t.len()];
            let dot: f64 = seg.iter().zip(&t).map(|(a, b)| *a as f64 * *b as f64).sum();
            let en: f64 = seg.iter().map(|x| (*x as f64).powi(2)).sum::<f64>().sqrt();
            if en > 1e-9 {
                let r = (dot / (en * tn)).abs();
                if r > best {
                    best = r;
                    best_lag = lag;
                }
            }
        }
        if best > 0.6 {
            lags.push(best_lag);
        }
    }
    if lags.len() < 4 {
        return Err(format!(
            "Only {} of {CLICKS} calibration clicks came back. Connect an output to an input (or hold the mic to a speaker), raise the level and try again.",
            lags.len()
        ));
    }
    lags.sort_unstable();
    let median = lags[lags.len() / 2];
    let agree = lags.iter().filter(|l| l.abs_diff(median) <= 2).count();
    if agree < 4 {
        return Err(format!("The clicks came back at inconsistent times ({lags:?} frames). Check the connection and try again."));
    }
    Ok(median as u32)
}

/// Where a take belongs. Recording started at song frame `start` and the
/// round trip is `latency` frames. Returns the clip's start frame and how
/// many frames to skip at the beginning of the recording (non-zero only when
/// the take would otherwise start before the song).
pub fn place_take(start: u64, latency: u64) -> (u64, u64) {
    (start.saturating_sub(latency), latency.saturating_sub(start))
}
