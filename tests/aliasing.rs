//! Aliasing checks: energy that isn't a harmonic of the played note.

use nebular::params::{index_of, InstrumentKind};
use nebular::project::*;
use nebular::render::render;
use soniclaw::dsp::advanced::spectral::{Complex32, FftProcessor};

const SR: u32 = 48_000;
const N: usize = 16_384;

/// dB of non-harmonic energy relative to harmonic energy, below `top` Hz.
fn alias_db(x: &[f32], f0: f32, top: f32) -> f64 {
    let mut fft = FftProcessor::new(N).unwrap();
    let mut buf: Vec<Complex32> = x[..N]
        .iter()
        .enumerate()
        .map(|(i, v)| {
            // Blackman-Harris
            let a = std::f32::consts::TAU * i as f32 / N as f32;
            let w =
                0.35875 - 0.48829 * a.cos() + 0.14128 * (2.0 * a).cos() - 0.01168 * (3.0 * a).cos();
            Complex32::new(v * w, 0.0)
        })
        .collect();
    fft.forward(&mut buf).unwrap();
    let bin_hz = SR as f32 / N as f32;
    let (mut harm, mut alias) = (0.0f64, 0.0f64);
    for (k, c) in buf.iter().enumerate().take(N / 2).skip(3) {
        let f = k as f32 * bin_hz;
        if f > top {
            break;
        }
        let p = (c.norm() as f64).powi(2);
        let nearest = (f / f0).round() * f0;
        if nearest > 0.0 && (f - nearest).abs() <= 5.0 * bin_hz {
            harm += p;
        } else {
            alias += p;
        }
    }
    10.0 * (alias / harm).log10()
}

fn synth_tone(wave: f32, key: u8) -> Vec<f32> {
    let mut p = Project {
        bpm: 120.0,
        ..Project::default()
    };
    p.master.inserts.clear();
    p.returns.iter_mut().for_each(|r| r.fx.clear());
    let t = p.add_track(TrackKind::Instrument, InstrumentKind::Synth, "s");
    let id = p.id();
    let tr = p.track_mut(t).unwrap();
    tr.inserts.clear();
    let s = InstrumentKind::Synth.specs();
    let v = &mut tr.instrument.params;
    for (k, x) in [
        ("osc1", wave),
        ("mix", 0.0),
        ("sub", 0.0),
        ("noise", 0.0),
        ("cutoff", 18000.0),
        ("reso", 0.0),
        ("env_amt", 0.0),
        ("keytrack", 0.0),
        ("amp_a", 0.001),
        ("amp_s", 1.0),
        ("vibrato", 0.0),
        ("lfo_cutoff", 0.0),
        ("glide", 0.0),
    ] {
        v[index_of(s, k)] = x;
    }
    tr.clips.push(Clip {
        id,
        start: 0.0,
        len: 4.0,
        name: "c".into(),
        muted: false,
        data: ClipData::Midi {
            notes: vec![MidiNote {
                key,
                start: 0.0,
                len: 4.0,
                velocity: 1.0,
            }],
        },
    });
    let out = render(&p, None, SR, 0.0, 2.0, 0.0, |_| {}).unwrap();
    out.chunks_exact(2).skip(4800).map(|f| f[0]).collect()
}

#[test]
fn synth_triangle_is_band_limited() {
    let key = 100; // ~2637 Hz
    let f0 = 440.0 * 2f32.powf((key as f32 - 69.0) / 12.0);
    let tri = alias_db(&synth_tone(3.0, key), f0, 20_000.0);
    let saw = alias_db(&synth_tone(0.0, key), f0, 20_000.0);
    println!("aliasing at {f0:.0} Hz: triangle {tri:.1} dB, saw {saw:.1} dB");
    // before: triangle -42 dB, saw -41 dB (no oversampling, naive triangle)
    assert!(tri < -80.0, "triangle aliasing {tri:.1} dB");
    assert!(saw < -55.0, "saw aliasing {saw:.1} dB");
}
