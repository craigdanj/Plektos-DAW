//! Offline engine checks: these drive the real engine block by block.

use nebular::demo::demo_project;
use nebular::engine::control::Controller;
use nebular::engine::MAX_BLOCK;
use nebular::media::Pool;
use nebular::params::{FxKind, InstrumentKind};
use nebular::project::*;
use nebular::render::{peak_db, render};
use soniclaw::core::{AudioBuffer, AudioProcessor, ProcessContext, ProcessSpec, Transport};

const SR: u32 = 48_000;

fn one_note_project(beat: f32) -> Project {
    let mut p = Project {
        bpm: 120.0,
        ..Project::default()
    };
    p.master.inserts.clear();
    let t = p.add_track(TrackKind::Instrument, InstrumentKind::Synth, "Synth");
    let id = p.id();
    let tr = p.track_mut(t).unwrap();
    tr.inserts.clear();
    tr.clips.push(Clip {
        id,
        start: 0.0,
        len: 8.0,
        name: "c".into(),
        muted: false,
        data: ClipData::Midi {
            notes: vec![MidiNote {
                key: 60,
                start: beat,
                len: 1.0,
                velocity: 1.0,
            }],
        },
    });
    p
}

fn onset(data: &[f32], threshold: f32) -> Option<usize> {
    data.chunks_exact(2).position(|f| f[0].abs() > threshold)
}

#[test]
fn demo_renders_audible_finite_audio() {
    let dir = std::env::temp_dir().join("nebular-test-demo");
    let p = demo_project(Some(&dir));
    assert_eq!(p.tracks.len(), 5, "drums, bass, pad, lead, texture");
    let out = render(&p, None, SR, 0.0, 8.0, 0.5, |_| {}).expect("render");
    assert!(out.iter().all(|s| s.is_finite()));
    let peak = peak_db(&out);
    assert!(peak > -30.0, "demo too quiet: {peak} dBFS");
    assert!(peak < 1.0, "demo clips: {peak} dBFS");
}

#[test]
fn notes_start_on_the_beat() {
    let p = one_note_project(2.0);
    let out = render(&p, None, SR, 0.0, 3.0, 0.0, |_| {}).unwrap();
    let at = onset(&out, 1e-4).expect("note sounded");
    let expected = 2 * SR as usize / 2; // beat 2 at 120 bpm = 1 s
    assert!(
        (at as i64 - expected as i64).abs() < 64,
        "onset {at}, expected {expected}"
    );
    assert!(
        out[..expected * 2 - 128].iter().all(|s| s.abs() < 1e-6),
        "sound before the note"
    );
}

#[test]
fn muted_and_unsoloed_tracks_are_silent() {
    let mut p = one_note_project(0.0);
    p.tracks[0].mute = true;
    let out = render(&p, None, SR, 0.0, 2.0, 0.0, |_| {}).unwrap();
    assert!(peak_db(&out) < -100.0);
    let mut p = one_note_project(0.0);
    let other = p.add_track(TrackKind::Instrument, InstrumentKind::Synth, "Other");
    p.track_mut(other).unwrap().solo = true;
    let out = render(&p, None, SR, 0.0, 2.0, 0.0, |_| {}).unwrap();
    assert!(
        peak_db(&out) < -100.0,
        "solo on another track silences this one"
    );
}

#[test]
fn volume_automation_overrides_the_fader() {
    let mut p = one_note_project(0.0);
    p.tracks[0].lane_mut(AutoTarget::Volume).points = vec![AutoPoint {
        beat: 0.0,
        value: 0.0,
    }];
    let out = render(&p, None, SR, 0.0, 2.0, 0.0, |_| {}).unwrap();
    assert!(peak_db(&out) < -100.0, "automation at -60 dB is silence");
}

#[test]
fn audio_clips_play_at_their_position() {
    let dir = std::env::temp_dir().join("nebular-test-audio");
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("click.wav");
    let mut data = vec![0.0f32; SR as usize * 2];
    data[0] = 0.8;
    data[1] = 0.8;
    nebular::render::write_wav(&wav, SR, &data, nebular::render::BitDepth::Float32).unwrap();
    let mut p = Project {
        bpm: 120.0,
        ..Project::default()
    };
    p.master.inserts.clear();
    let t = p.add_track(TrackKind::Audio, InstrumentKind::None, "Audio");
    let id = p.id();
    let tr = p.track_mut(t).unwrap();
    tr.inserts.clear();
    // 64-frame edge fade would hide a first-sample impulse; start the source earlier
    tr.clips.push(Clip {
        id,
        start: 1.0,
        len: 1.0,
        name: "c".into(),
        muted: false,
        data: ClipData::Audio {
            source: wav.to_string_lossy().into(),
            offset: -0.0,
            gain_db: 0.0,
        },
    });
    data[0] = 0.0;
    data[1] = 0.0;
    data[2000] = 0.8;
    data[2001] = 0.8;
    nebular::render::write_wav(&wav, SR, &data, nebular::render::BitDepth::Float32).unwrap();
    let out = render(&p, None, SR, 0.0, 3.0, 0.0, |_| {}).unwrap();
    let at = onset(&out, 0.1).expect("clip played");
    assert_eq!(
        at,
        SR as usize / 2 + 1000,
        "beat 1 = 0.5 s, plus 1000 frames into the source"
    );
}

#[test]
fn loop_wraps_the_playhead() {
    let p = {
        let mut p = one_note_project(0.0);
        p.loop_on = true;
        p.loop_range = (0.0, 1.0);
        p
    };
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
    ctrl.sync(&p, &mut pool);
    ctrl.play();
    let mut buf = vec![0.0f32; MAX_BLOCK * 2];
    let mut max_pos = 0;
    for _ in 0..(SR as usize * 2 / MAX_BLOCK) {
        let mut b = AudioBuffer::new(&mut buf, 2).unwrap();
        engine.process(
            &mut b,
            &ProcessContext {
                events: &[],
                transport: Transport::default(),
            },
        );
        max_pos = max_pos.max(ctrl.position());
        ctrl.sync(&p, &mut pool);
    }
    let loop_end = SR as u64 / 2;
    assert!(
        max_pos <= loop_end,
        "position {max_pos} passed loop end {loop_end}"
    );
}

#[test]
fn project_json_round_trips() {
    let mut p = demo_project(None);
    let id = p.id();
    p.tracks[0].inserts.push(Insert::new(id, FxKind::Reverb));
    let json = serde_json::to_string_pretty(&p).unwrap();
    let back: Project = serde_json::from_str(&json).unwrap();
    assert_eq!(p, back);
}

#[test]
fn every_effect_builds_and_processes() {
    for kind in FxKind::ALL {
        let mut p = one_note_project(0.0);
        let id = p.id();
        p.tracks[0].inserts.push(Insert::new(id, kind));
        let out = render(&p, None, SR, 0.0, 1.0, 0.0, |_| {}).unwrap();
        assert!(out.iter().all(|s| s.is_finite()), "{kind:?} produced NaN");
        assert!(!kind.specs().is_empty(), "{kind:?} has parameters");
    }
}

#[test]
fn audio_thread_does_not_allocate() {
    // the whole demo: synths, drums, an audio clip, inserts, sends, automation, metronome, loop
    let dir = std::env::temp_dir().join("nebular-test-alloc");
    let mut p = demo_project(Some(&dir));
    p.metronome = true;
    p.loop_on = true;
    p.loop_range = (0.0, 2.0);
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
    ctrl.sync(&p, &mut pool);
    ctrl.play();
    let mut buf = vec![0.0f32; MAX_BLOCK * 2];
    let ctx = ProcessContext {
        events: &[],
        transport: Transport::default(),
    };
    // warm up: swap in the snapshot and processors
    for _ in 0..8 {
        let mut b = AudioBuffer::new(&mut buf, 2).unwrap();
        engine.process(&mut b, &ctx);
    }
    let info = allocation_counter::measure(|| {
        for _ in 0..(SR as usize * 3 / MAX_BLOCK) {
            let mut b = AudioBuffer::new(&mut buf, 2).unwrap();
            engine.process(&mut b, &ctx);
        }
    });
    assert_eq!(
        info.count_total, 0,
        "process allocated {} times",
        info.count_total
    );
    assert!(
        ctrl.position() < (sr * 1.1) as u64,
        "looped inside the first bar"
    );

    // live edits while playing: new track, new insert, moved clip, deleted track
    let t = p.add_track(TrackKind::Instrument, InstrumentKind::Synth, "New");
    let id = p.id();
    p.tracks[1].inserts.push(Insert::new(id, FxKind::Delay));
    p.tracks[0].clips[0].start += 0.5;
    p.tracks.retain(|x| x.name != "Lead");
    let _ = t;
    ctrl.sync(&p, &mut pool);
    let info = allocation_counter::measure(|| {
        for _ in 0..64 {
            let mut b = AudioBuffer::new(&mut buf, 2).unwrap();
            engine.process(&mut b, &ctx);
        }
    });
    assert_eq!(
        info.count_total, 0,
        "swapping in edits allocated {} times",
        info.count_total
    );
    ctrl.sync(&p, &mut pool); // frees the retired snapshot on this thread
    assert!(buf.iter().all(|s| s.is_finite()));
}

#[test]
fn integer_exports_are_dithered() {
    use nebular::render::{write_wav, BitDepth};
    // a 1 kHz sine at 0.4 LSB of 16-bit: plain rounding turns it into digital silence
    let lsb = 1.0 / 32768.0;
    let n = SR as usize;
    let sine: Vec<f32> = (0..n)
        .flat_map(|i| {
            let v = 0.4 * lsb * (std::f32::consts::TAU * 1000.0 * i as f32 / SR as f32).sin();
            [v, v]
        })
        .collect();
    let path = std::env::temp_dir().join("nebular-dither-16.wav");
    write_wav(&path, SR, &sine, BitDepth::Int16).unwrap();
    let mut r = hound::WavReader::open(&path).unwrap();
    let got: Vec<i16> = r.samples::<i16>().map(|s| s.unwrap()).collect();
    assert_eq!(got.len(), sine.len());
    let nonzero = got.iter().filter(|s| **s != 0).count();
    assert!(
        nonzero > got.len() / 5,
        "dither noise present ({nonzero} non-zero samples)"
    );
    assert!(
        got.iter().all(|s| s.abs() <= 2),
        "dither stays within ±2 LSB"
    );
    // the signal survives: correlation with the sine is clearly positive
    let corr: f64 = got
        .iter()
        .zip(&sine)
        .map(|(a, b)| *a as f64 * *b as f64)
        .sum();
    assert!(corr > 0.0, "signal preserved under the dither");
    // full-scale values still reach the rails without wrapping
    let loud = vec![1.5f32, -1.5, 0.5, -0.5];
    write_wav(&path, SR, &loud, BitDepth::Int24).unwrap();
    let v: Vec<i32> = hound::WavReader::open(&path)
        .unwrap()
        .samples::<i32>()
        .map(|s| s.unwrap())
        .collect();
    assert!(v[0] >= 8_388_600 && v[1] <= -8_388_600, "{v:?}");
    assert!((v[2] - 4_194_304).abs() <= 2, "{v:?}");
}

#[test]
fn input_trim_and_clip_detection() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut p = Project {
        bpm: 120.0,
        ..Project::default()
    };
    p.master.inserts.clear();
    let t = p.add_track(TrackKind::Audio, InstrumentKind::None, "Mic");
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
    ctrl.sync(&p, &mut pool);
    let sh = ctrl.shared.clone();
    sh.input_active.store(true, Relaxed);
    sh.record_audio_track.store(t, Relaxed);
    sh.recording.store(true, Relaxed);
    sh.input_gain.set(2.0); // +6 dB
    ctrl.play();
    let ctx = ProcessContext {
        events: &[],
        transport: Transport::default(),
    };
    let mut run = |level: f32| {
        // a duplex host hands the engine its input in the buffer
        let mut buf = vec![level; MAX_BLOCK * 2];
        let mut b = AudioBuffer::new(&mut buf, 2).unwrap();
        engine.process(&mut b, &ctx);
    };
    run(0.25);
    let mut got = Vec::new();
    while let Ok(s) = ctrl.input.pop() {
        got.push(s);
    }
    assert_eq!(got.len(), MAX_BLOCK * 2);
    assert!(
        got.iter().all(|s| (*s - 0.5).abs() < 1e-6),
        "trim applied to the recorded input"
    );
    assert!(!sh.input_clip.load(Relaxed), "0.25 is not clipping");
    // trim can push the recording past 0 dBFS without the converter clipping
    run(0.9);
    assert!(!sh.input_clip.load(Relaxed));
    run(1.0);
    assert!(sh.input_clip.load(Relaxed), "full-scale input flagged");
}
