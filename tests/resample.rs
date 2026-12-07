//! Imported audio at another rate is converted with Soniclaw's best resampler.

use cadence::media::Pool;

/// THD+N of a resampled sine: residual after a least-squares sine fit, in dB.
fn residual_db(x: &[f32], freq: f64, rate: f64) -> f64 {
    let w = std::f64::consts::TAU * freq / rate;
    let (mut ss, mut sc, mut cc, mut xs, mut xc) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, v) in x.iter().enumerate() {
        let (s, c) = ((w * i as f64).sin(), (w * i as f64).cos());
        ss += s * s;
        sc += s * c;
        cc += c * c;
        xs += *v as f64 * s;
        xc += *v as f64 * c;
    }
    let det = ss * cc - sc * sc;
    let a = (xs * cc - xc * sc) / det;
    let b = (xc * ss - xs * sc) / det;
    let (mut sig, mut err) = (0.0, 0.0);
    for (i, v) in x.iter().enumerate() {
        let fit = a * (w * i as f64).sin() + b * (w * i as f64).cos();
        sig += fit * fit;
        err += (*v as f64 - fit).powi(2);
    }
    10.0 * (err / sig).log10()
}

#[test]
fn imported_audio_is_resampled_cleanly() {
    let dir = std::env::temp_dir().join("cadence-resample");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sine-44k1.wav");
    // 9 kHz: high enough that a poor interpolator leaves images and droop
    let src: Vec<f32> = (0..44_100)
        .flat_map(|i| {
            // computed in f64: an f32 phase loses precision over a second of samples
            let v = (0.5 * (std::f64::consts::TAU * 9000.0 * i as f64 / 44_100.0).sin()) as f32;
            [v, v]
        })
        .collect();
    cadence::render::write_wav(&path, 44_100, &src, cadence::render::BitDepth::Float32).unwrap();
    let mut pool = Pool::new(48_000);
    let m = pool.load(&path.to_string_lossy()).unwrap();
    assert_eq!(m.original_rate, 44_100);
    let left: Vec<f32> = m.data.samples.chunks_exact(2).map(|f| f[0]).collect();
    // ignore the filter's edges
    let mid = &left[4_800..left.len() - 4_800];
    let db = residual_db(mid, 9000.0, 48_000.0);
    println!("resampled 9 kHz sine: THD+N {db:.1} dB");
    // SincBest measures about -130 dB here; SincFast about -101 dB
    assert!(db < -120.0, "resampling residual {db:.1} dB");
}
