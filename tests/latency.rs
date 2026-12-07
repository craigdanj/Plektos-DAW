//! Recording latency: calibration through a simulated loopback cable, and
//! end-to-end take alignment.

use cadence::engine::control::Controller;
use cadence::engine::latency::{measure_latency, place_take, template};
use cadence::engine::{RecEvent, MAX_BLOCK};
use cadence::media::Pool;
use cadence::params::InstrumentKind;
use cadence::project::*;
use soniclaw::core::{AudioBuffer, AudioProcessor, ProcessContext, ProcessSpec, Transport};
use std::collections::VecDeque;
use std::sync::atomic::Ordering::Relaxed;

const SR: u32 = 48_000;

/// A duplex device whose output is cabled back to its input `delay` frames
/// later, scaled by `gain`, with a little noise.
struct Loopback {
    line: VecDeque<f32>,
    gain: f32,
    seed: u32,
}

impl Loopback {
    fn new(delay: usize, gain: f32) -> Self {
        // a real duplex device can't return audio within the block it was written in
        assert!(
            delay >= MAX_BLOCK,
            "loopback shorter than one block isn't physical"
        );
        Self {
            line: std::iter::repeat_n(0.0, delay * 2).collect(),
            gain,
            seed: 1,
        }
    }
    fn block(&mut self, engine: &mut impl AudioProcessor) {
        let mut buf = vec![0.0f32; MAX_BLOCK * 2];
        for s in buf.iter_mut() {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 17;
            self.seed ^= self.seed << 5;
            let noise = (self.seed as f32 / u32::MAX as f32 - 0.5) * 0.002;
            *s = self.line.pop_front().unwrap_or(0.0) * self.gain + noise;
        }
        let mut b = AudioBuffer::new(&mut buf, 2).unwrap();
        engine.process(
            &mut b,
            &ProcessContext {
                events: &[],
                transport: Transport::default(),
            },
        );
        self.line.extend(buf);
    }
}

fn engine_for(p: &Project) -> (Controller, impl AudioProcessor, Pool) {
    let sr = SR as f64;
    let mut pool = Pool::new(SR);
    let (mut ctrl, mut engine) = Controller::new(sr);
    engine
        .prepare(ProcessSpec {
            sample_rate: sr,
            max_block_frames: MAX_BLOCK,
            channels: 2,
        })
        .unwrap();
    ctrl.sync(p, &mut pool);
    ctrl.shared.input_active.store(true, Relaxed);
    (ctrl, engine, pool)
}

#[test]
fn takes_move_earlier_by_the_round_trip() {
    assert_eq!(place_take(48_000, 600), (47_400, 0));
    // recording from the very start: clip at 0, skip the latency
    assert_eq!(place_take(0, 600), (0, 600));
    assert_eq!(place_take(200, 600), (0, 400));
    assert_eq!(place_take(5_000, 0), (5_000, 0));
}

#[test]
fn calibration_measures_a_loopback_delay() {
    for (delay, gain) in [(777usize, 0.3f32), (2_048, -0.8), (300, 1.0)] {
        let mut p = Project::default();
        p.master.inserts.clear();
        let (mut ctrl, mut engine, _pool) = engine_for(&p);
        ctrl.shared.calibrate.store(true, Relaxed);
        let mut dev = Loopback::new(delay, gain);
        let mut capture: Option<Vec<f32>> = None;
        let mut done = false;
        for _ in 0..2_000 {
            dev.block(&mut engine);
            while let Ok(e) = ctrl.record.pop() {
                match e {
                    RecEvent::CalibrationStart => capture = Some(Vec::new()),
                    RecEvent::CalibrationEnd => done = true,
                    _ => {}
                }
            }
            while let Ok(s) = ctrl.input.pop() {
                if let Some(c) = capture.as_mut() {
                    c.push(s);
                }
            }
            if done {
                break;
            }
        }
        assert!(done, "calibration finished");
        assert!(!ctrl.shared.calibrate.load(Relaxed), "request cleared");
        let left: Vec<f32> = capture.unwrap().chunks_exact(2).map(|f| f[0]).collect();
        assert_eq!(
            measure_latency(&left, SR as f64),
            Ok(delay as u32),
            "delay {delay}, gain {gain}"
        );
    }
}

#[test]
fn calibration_reports_a_missing_loopback() {
    let silence = vec![0.0f32; SR as usize * 3];
    assert!(measure_latency(&silence, SR as f64).is_err());
}

#[test]
fn recorded_take_lines_up_with_what_was_played() {
    // the song plays a burst at beat 2 (1.0 s at 120 bpm) from an audio clip
    let dir = std::env::temp_dir().join("cadence-latency");
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("burst.wav");
    let t = template(SR as f64);
    let mut src = vec![0.0f32; SR as usize * 2];
    let at = SR as usize / 2; // 0.5 s into the clip
    for (i, v) in t.iter().enumerate() {
        src[(at + i) * 2] = *v;
        src[(at + i) * 2 + 1] = *v;
    }
    cadence::render::write_wav(&wav, SR, &src, cadence::render::BitDepth::Float32).unwrap();
    let mut p = Project {
        bpm: 120.0,
        ..Project::default()
    };
    p.master.inserts.clear();
    p.returns.iter_mut().for_each(|r| r.fx.clear());
    let player = p.add_track(TrackKind::Audio, InstrumentKind::None, "Player");
    let mic = p.add_track(TrackKind::Audio, InstrumentKind::None, "Mic");
    let id = p.id();
    for t in p.tracks.iter_mut() {
        t.inserts.clear();
    }
    p.track_mut(player).unwrap().clips.push(Clip {
        id,
        start: 1.0,
        len: 4.0,
        name: "b".into(),
        muted: false,
        data: ClipData::Audio {
            source: wav.to_string_lossy().into(),
            offset: 0.0,
            gain_db: 0.0,
        },
    });
    let played_at = SR as u64 / 2 + at as u64; // beat 1 = 0.5 s, plus 0.5 s into the clip

    let delay = 913;
    let (mut ctrl, mut engine, _pool) = engine_for(&p);
    let sh = ctrl.shared.clone();
    sh.record_audio_track.store(mic, Relaxed);
    sh.recording.store(true, Relaxed);
    ctrl.locate(SR as u64 / 4); // start recording mid-way, not on a block boundary of the song
    ctrl.play();
    let mut dev = Loopback::new(delay, 0.5);
    let (mut start, mut audio) = (None, Vec::new());
    for _ in 0..(SR as usize * 2 / MAX_BLOCK) {
        dev.block(&mut engine);
        while let Ok(e) = ctrl.record.pop() {
            if let RecEvent::AudioStart { frame } = e {
                start = Some(frame);
            }
        }
        while let Ok(s) = ctrl.input.pop() {
            audio.push(s);
        }
    }
    let start = start.expect("recording started");
    // where is the burst in the recording?
    let left: Vec<f32> = audio.chunks_exact(2).map(|f| f[0]).collect();
    let found = (0..left.len() - t.len())
        .max_by(|a, b| {
            let ca: f32 = t.iter().zip(&left[*a..]).map(|(x, y)| x * y).sum();
            let cb: f32 = t.iter().zip(&left[*b..]).map(|(x, y)| x * y).sum();
            ca.total_cmp(&cb)
        })
        .unwrap();
    // without compensation the take is `delay` frames late
    assert_eq!(start + found as u64, played_at + delay as u64);
    // with it, the burst sits exactly where the song played it
    let (clip_start, skip) = place_take(start, delay as u64);
    assert_eq!(clip_start + found as u64 - skip, played_at);
}
