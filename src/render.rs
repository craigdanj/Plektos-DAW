//! Offline bounce: the same engine, driven block by block without a device.

use crate::engine::control::Controller;
use crate::engine::MAX_BLOCK;
use crate::media::Pool;
use crate::project::Project;
use soniclaw::core::{AudioBuffer, AudioProcessor, ProcessContext, ProcessSpec, Transport};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitDepth {
    Int16,
    Int24,
    Float32,
}

/// Render `project` from `start` to `end` beats plus `tail` seconds of
/// reverb/delay ring-out. Returns stereo interleaved samples.
pub fn render(
    project: &Project,
    base: Option<PathBuf>,
    sample_rate: u32,
    start: f32,
    end: f32,
    tail: f32,
    mut progress: impl FnMut(f32),
) -> Result<Vec<f32>, String> {
    let sr = sample_rate as f64;
    let mut pool = Pool::new(sample_rate);
    pool.base = base;
    let missing = pool.load_all(&project.media());
    if !missing.is_empty() {
        return Err(format!("missing audio: {}", missing.join(", ")));
    }
    let mut p = project.clone();
    p.loop_on = false;
    p.metronome = false;
    let (mut ctrl, mut engine) = Controller::offline(sr);
    engine
        .prepare(ProcessSpec {
            sample_rate: sr,
            max_block_frames: MAX_BLOCK,
            channels: 2,
        })
        .map_err(|e| format!("{e:?}"))?;
    ctrl.sync(&p, &mut pool);
    let fpb = sr * p.seconds_per_beat();
    let first = (start.max(0.0) as f64 * fpb) as u64;
    ctrl.locate(first);
    ctrl.play();
    let total = (((end - start).max(0.0) as f64 * fpb) + tail.max(0.0) as f64 * sr) as usize;
    let mut out = vec![0.0f32; total * 2];
    let mut done = 0;
    while done < total {
        let n = (total - done).min(MAX_BLOCK);
        let block = &mut out[done * 2..(done + n) * 2];
        let mut buf = AudioBuffer::new(block, 2).map_err(|e| format!("{e:?}"))?;
        engine.process(
            &mut buf,
            &ProcessContext {
                events: &[],
                transport: Transport::default(),
            },
        );
        done += n;
        // free retired snapshots and drain the meter tap
        ctrl.sync(&p, &mut pool);
        while ctrl.tap.pop().is_ok() {}
        if done % (MAX_BLOCK * 64) == 0 {
            progress(done as f32 / total.max(1) as f32);
        }
    }
    progress(1.0);
    Ok(out)
}

/// Render each track on its own (solo), named after the track.
pub fn render_stems(
    project: &Project,
    base: Option<PathBuf>,
    sample_rate: u32,
    start: f32,
    end: f32,
    tail: f32,
    mut progress: impl FnMut(f32),
) -> Result<Vec<(String, Vec<f32>)>, String> {
    let n = project.tracks.len().max(1) as f32;
    let mut stems = Vec::new();
    for (i, t) in project.tracks.iter().enumerate() {
        let mut p = project.clone();
        for o in p.tracks.iter_mut() {
            o.solo = o.id == t.id;
            if o.id == t.id {
                o.mute = false;
            }
        }
        let audio = render(&p, base.clone(), sample_rate, start, end, tail, |f| {
            progress((i as f32 + f) / n)
        })?;
        stems.push((t.name.clone(), audio));
    }
    Ok(stems)
}

/// Write stereo `data` as a WAV file.
///
/// 16- and 24-bit files are quantised with TPDF dither (Soniclaw's
/// `dither::Quantizer`), so quiet passages and fades keep a smooth noise floor
/// instead of turning into rounding distortion. 32-bit float is written as is.
pub fn write_wav(
    path: &Path,
    sample_rate: u32,
    data: &[f32],
    depth: BitDepth,
) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: match depth {
            BitDepth::Int16 => 16,
            BitDepth::Int24 => 24,
            BitDepth::Float32 => 32,
        },
        sample_format: if depth == BitDepth::Float32 {
            hound::SampleFormat::Float
        } else {
            hound::SampleFormat::Int
        },
    };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    let clean = |s: f32| {
        if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    };
    match depth {
        BitDepth::Float32 => {
            for s in data {
                w.write_sample(if s.is_finite() { *s } else { 0.0 })
                    .map_err(|e| e.to_string())?;
            }
        }
        BitDepth::Int16 | BitDepth::Int24 => {
            use soniclaw::dsp::dither::{Depth, Quantizer, Settings, Shaping};
            let d = if depth == BitDepth::Int16 {
                Depth::Pcm16
            } else {
                Depth::Pcm24
            };
            let mut q = Quantizer::new(
                Settings {
                    depth: d,
                    shaping: Shaping::Flat,
                    seed: 0x5EED_CADE,
                },
                2,
            )
            .map_err(|e| format!("{e:?}"))?;
            const CHUNK: usize = 1 << 16;
            let mut input = vec![0.0f32; CHUNK];
            let mut output = vec![0i32; CHUNK];
            for block in data.chunks(CHUNK) {
                let n = block.len() & !1;
                for (i, s) in block[..n].iter().enumerate() {
                    input[i] = clean(*s);
                }
                q.process(&input[..n], &mut output[..n])
                    .map_err(|e| format!("{e:?}"))?;
                for v in &output[..n] {
                    if depth == BitDepth::Int16 {
                        w.write_sample(*v as i16)
                    } else {
                        w.write_sample(*v)
                    }
                    .map_err(|e| e.to_string())?;
                }
            }
        }
    }
    w.finalize().map_err(|e| e.to_string())
}

/// Peak level of a render, in dBFS.
pub fn peak_db(data: &[f32]) -> f32 {
    let p = data.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    20.0 * p.max(1e-9).log10()
}

/// Render the project to a file. Returns the peak level.
pub fn export(
    project: &Project,
    base: Option<PathBuf>,
    path: &Path,
    sample_rate: u32,
    depth: BitDepth,
    progress: impl FnMut(f32),
) -> Result<f32, String> {
    let end = project.song_end().max(project.beats_per_bar as f32);
    let audio = render(project, base, sample_rate, 0.0, end, 2.5, progress)?;
    write_wav(path, sample_rate, &audio, depth)?;
    Ok(peak_db(&audio))
}
