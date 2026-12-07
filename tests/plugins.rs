//! CLAP hosting end to end, against Soniclaw's demo plug-ins
//! (`Soniclaw Gain` and `Soniclaw Synth` in `libsoniclaw_clap_demo`).
//!
//! The module comes from `CADENCE_TEST_CLAP`, or Soniclaw's debug build next to
//! this repository. Without it the tests print a note and pass.

use cadence::engine::control::Controller;
use cadence::engine::MAX_BLOCK;
use cadence::media::Pool;
use cadence::params::{FxKind, InstrumentKind};
use cadence::plugins::{self, Format, PluginRef};
use cadence::project::*;
use cadence::render::{peak_db, render};
use soniclaw::core::{AudioBuffer, AudioProcessor, ProcessContext, ProcessSpec, Transport};
use std::path::PathBuf;

const SR: u32 = 48_000;

fn demo_module() -> Option<PathBuf> {
    let p = std::env::var_os("CADENCE_TEST_CLAP")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../Soniclaw/target/debug/libsoniclaw_clap_demo.so")
        });
    if p.exists() {
        Some(p.canonicalize().unwrap())
    } else {
        eprintln!("skipping: no CLAP demo module at {}", p.display());
        None
    }
}

fn plugin(path: &std::path::Path, id: &str, name: &str) -> PluginRef {
    PluginRef {
        format: Format::Clap,
        path: path.to_path_buf(),
        id: id.into(),
        name: name.into(),
        vendor: "Soniclaw".into(),
    }
}

fn synth_project() -> Project {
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
                start: 0.0,
                len: 2.0,
                velocity: 1.0,
            }],
        },
    });
    p
}

fn rms(d: &[f32]) -> f32 {
    (d.iter().map(|x| x * x).sum::<f32>() / d.len().max(1) as f32).sqrt()
}

/// A live controller/engine pair, synced and running `blocks` blocks.
fn live(p: &Project, blocks: usize) -> (Controller, cadence::engine::Engine, Pool, Vec<f32>) {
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
    assert!(ctrl.notes.is_empty(), "load errors: {:?}", ctrl.notes);
    ctrl.play();
    let mut out = Vec::new();
    let mut buf = vec![0.0f32; MAX_BLOCK * 2];
    for _ in 0..blocks {
        let mut b = AudioBuffer::new(&mut buf, 2).unwrap();
        engine.process(
            &mut b,
            &ProcessContext {
                events: &[],
                transport: Transport::default(),
            },
        );
        out.extend_from_slice(&buf);
        ctrl.sync(p, &mut pool);
    }
    (ctrl, engine, pool, out)
}

#[test]
fn scan_child_lists_the_demo_plugins() {
    let Some(m) = demo_module() else { return };
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_cadence"));
    // SAFETY: the demo module is part of this test setup.
    let report = unsafe {
        soniclaw::host::studio::registry::scan(
            &exe,
            &m,
            soniclaw::host::formats::PluginFormat::Clap,
            std::time::Duration::from_secs(20),
        )
    }
    .unwrap();
    assert!(report.error.is_none(), "{:?}", report.error);
    let ids: Vec<_> = report.products.iter().map(|p| p.id.as_str()).collect();
    assert!(ids.contains(&"org.soniclaw.gain"), "{ids:?}");
    assert!(ids.contains(&"org.soniclaw.synth"), "{ids:?}");

    // a broken module is reported, not fatal
    let bad = std::env::temp_dir().join("cadence-not-a-plugin.clap");
    std::fs::write(&bad, b"nope").unwrap();
    let r = unsafe {
        soniclaw::host::studio::registry::scan(
            &exe,
            &bad,
            soniclaw::host::formats::PluginFormat::Clap,
            std::time::Duration::from_secs(20),
        )
    }
    .unwrap();
    assert!(r.error.is_some());
}

#[test]
fn clap_instrument_plays_notes() {
    let Some(m) = demo_module() else { return };
    let mut p = synth_project();
    p.tracks[0].instrument = Instrument::plugin(plugin(&m, "org.soniclaw.synth", "Soniclaw Synth"));
    let out = render(&p, None, SR, 0.0, 2.0, 0.0, |_| {}).expect("render");
    assert!(out.iter().all(|s| s.is_finite()));
    let peak = peak_db(&out);
    assert!(peak > -40.0, "plug-in synth silent: {peak} dBFS");
    // the note ends at beat 2 (1 s): after a release the plug-in is quiet
    let tail = render(&p, None, SR, 2.0, 4.0, 0.0, |_| {}).unwrap();
    assert!(rms(&tail[SR as usize..]) < 1e-3, "note kept sounding");
}

#[test]
fn clap_effect_changes_the_sound_and_keeps_its_state() {
    let Some(m) = demo_module() else { return };
    let dry = render(&synth_project(), None, SR, 0.0, 1.0, 0.0, |_| {}).unwrap();

    let mut p = synth_project();
    let id = p.id();
    p.tracks[0].inserts.push(Insert::plugin(
        id,
        plugin(&m, "org.soniclaw.gain", "Soniclaw Gain"),
    ));
    // default gain leaves the level alone (or close to it)
    let (mut ctrl, engine, _pool, _) = live(&p, 4);
    let key = plugins::insert_key(id);
    let params = ctrl.plugins.parameters(&key);
    assert!(!params.is_empty(), "gain plug-in has parameters");
    let gain = params
        .iter()
        .find(|q| q.name.to_lowercase().contains("gain"))
        .unwrap_or(&params[0])
        .clone();
    eprintln!("gain parameter: {gain:?}");
    // turn it down, then save the state into the project
    let low = gain.min + (gain.max - gain.min) * 0.1;
    ctrl.plugins.set_parameter(&key, gain.id, low).unwrap();
    p.plugin_states = ctrl.snapshot_plugins(&p);
    assert!(p.plugin_states.0.contains_key(&key));
    drop(engine);
    drop(ctrl);

    // the state survives the project file
    let json = serde_json::to_string(&p).unwrap();
    let back: Project = serde_json::from_str(&json).unwrap();
    assert!(back.plugin_states.0.contains_key(&key));
    let quiet = render(&back, None, SR, 0.0, 1.0, 0.0, |_| {}).unwrap();
    assert!(
        rms(&quiet) < rms(&dry) * 0.5 && rms(&quiet) > rms(&dry) * 0.001,
        "restored low gain should be quieter but not silent: {} vs {}",
        rms(&quiet),
        rms(&dry)
    );

    // reloaded live, the plug-in keeps running (loading state makes it ask the
    // host to re-read its parameter values, which must not stop processing)
    let (mut ctrl, engine, _pool, out) = live(&back, 64);
    ctrl.plugins.poll();
    let slot = ctrl.plugins.slot(&key).unwrap();
    assert!(slot.error.is_none(), "{:?}", slot.error);
    assert!(rms(&out) > 0.0, "restored plug-in produces sound");
    let restored = ctrl.plugins.parameters(&key);
    let g = restored.iter().find(|q| q.id == gain.id).unwrap();
    assert!((g.value - low).abs() < 1e-3, "gain restored: {}", g.value);
    drop(engine);
    drop(ctrl);

    // bypassed, it passes the dry signal
    let mut byp = back.clone();
    byp.tracks[0].inserts[0].enabled = false;
    let out = render(&byp, None, SR, 0.0, 1.0, 0.0, |_| {}).unwrap();
    assert!((rms(&out) - rms(&dry)).abs() < rms(&dry) * 0.01);
}

#[test]
fn plugins_do_not_allocate_on_the_audio_thread() {
    let Some(m) = demo_module() else { return };
    let mut p = synth_project();
    p.tracks[0].instrument = Instrument::plugin(plugin(&m, "org.soniclaw.synth", "Soniclaw Synth"));
    let id = p.id();
    p.tracks[0].inserts.push(Insert::plugin(
        id,
        plugin(&m, "org.soniclaw.gain", "Soniclaw Gain"),
    ));
    p.loop_on = true;
    p.loop_range = (0.0, 1.0);
    let (ctrl, mut engine, _pool, _) = live(&p, 8);
    let mut buf = vec![0.0f32; MAX_BLOCK * 2];
    let ctx = ProcessContext {
        events: &[],
        transport: Transport::default(),
    };
    let info = allocation_counter::measure(|| {
        for _ in 0..(SR as usize * 2 / MAX_BLOCK) {
            let mut b = AudioBuffer::new(&mut buf, 2).unwrap();
            engine.process(&mut b, &ctx);
        }
    });
    assert_eq!(
        info.count_total, 0,
        "process allocated {} times",
        info.count_total
    );
    drop(engine);
    drop(ctrl);
}

#[test]
fn replacing_and_removing_plugins_while_running() {
    let Some(m) = demo_module() else { return };
    let mut p = synth_project();
    let id = p.id();
    p.tracks[0].inserts.push(Insert::plugin(
        id,
        plugin(&m, "org.soniclaw.gain", "Soniclaw Gain"),
    ));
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
    ctrl.play();
    let mut buf = vec![0.0f32; MAX_BLOCK * 2];
    let ctx = ProcessContext {
        events: &[],
        transport: Transport::default(),
    };
    let mut run = |ctrl: &mut Controller, p: &Project, n: usize| {
        for _ in 0..n {
            ctrl.sync(p, &mut pool);
            let mut b = AudioBuffer::new(&mut buf, 2).unwrap();
            engine.process(&mut b, &ctx);
            assert!(buf.iter().all(|s| s.is_finite()));
        }
    };
    run(&mut ctrl, &p, 8);
    // add an EQ in front: the chain is rebuilt, the plug-in reloaded with its state
    let eq = p.id();
    p.tracks[0].inserts.insert(0, Insert::new(eq, FxKind::Eq));
    run(&mut ctrl, &p, 8);
    assert!(ctrl.plugins.slot(&plugins::insert_key(id)).is_some());
    // swap the instrument for the plug-in synth, then delete the track
    p.tracks[0].instrument = Instrument::plugin(plugin(&m, "org.soniclaw.synth", "Soniclaw Synth"));
    run(&mut ctrl, &p, 8);
    assert!(ctrl
        .plugins
        .slot(&plugins::instrument_key(p.tracks[0].id))
        .is_some());
    p.tracks.clear();
    run(&mut ctrl, &p, 8);
    assert!(ctrl.plugins.is_empty());
    // saving snapshots and restarts every plug-in without losing any
    let mut p = synth_project();
    let id = p.id();
    p.tracks[0].inserts.push(Insert::plugin(
        id,
        plugin(&m, "org.soniclaw.gain", "Soniclaw Gain"),
    ));
    run(&mut ctrl, &p, 4);
    let states = ctrl.snapshot_plugins(&p);
    assert_eq!(states.0.len(), 1);
    run(&mut ctrl, &p, 4);
    let slot = ctrl.plugins.slot(&plugins::insert_key(id)).unwrap();
    assert!(!slot.stale, "reloaded after the snapshot");
}

fn vst3_module() -> Option<PathBuf> {
    let p = std::env::var_os("CADENCE_TEST_VST3")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../Soniclaw/build/formats/Release/SoniclawReference.vst3")
        });
    if p.exists() {
        Some(p.canonicalize().unwrap())
    } else {
        eprintln!("skipping: no VST3 test bundle at {}", p.display());
        None
    }
}

/// Soniclaw's reference "Precision Gain", built as a VST3 by `tools/build-formats.py`.
fn vst3_gain(m: &std::path::Path) -> PluginRef {
    PluginRef {
        format: Format::Vst3,
        path: m.to_path_buf(),
        id: "4612E1679E7D52ECA7B3F0FDB7BD9D2B".into(),
        name: "Soniclaw Precision Gain".into(),
        vendor: "Soniclaw".into(),
    }
}

fn first_sound(d: &[f32]) -> usize {
    d.chunks_exact(2)
        .position(|f| f[0].abs() > 1e-4)
        .expect("sound")
}

#[test]
fn vst3_effect_offline_and_live_stay_in_time() {
    let Some(m) = vst3_module() else { return };
    let mut p = synth_project();
    p.tracks[0].clips[0].data = ClipData::Midi {
        notes: vec![MidiNote {
            key: 60,
            start: 1.0,
            len: 1.0,
            velocity: 1.0,
        }],
    };
    let dry = render(&p, None, SR, 0.0, 3.0, 0.0, |_| {}).unwrap();
    let id = p.id();
    p.tracks[0].inserts.push(Insert::plugin(id, vst3_gain(&m)));

    // offline bounce: the VST3 runs in its offline mode
    let wet = render(&p, None, SR, 0.0, 3.0, 0.0, |_| {}).unwrap();
    assert_eq!(first_sound(&wet), first_sound(&dry), "bounce is in time");
    assert!(rms(&wet) > rms(&dry) * 0.1, "VST3 passes audio");

    // live: the worker bridge adds latency; the track reads ahead to hide it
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
    assert!(ctrl.notes.is_empty(), "{:?}", ctrl.notes);
    let lat = ctrl
        .plugins
        .slot(&plugins::insert_key(id))
        .unwrap()
        .owner
        .latency_frames();
    assert!(lat >= 1024, "VST3 bridge latency reported: {lat}");
    ctrl.play();
    let mut out = Vec::new();
    let mut buf = vec![0.0f32; MAX_BLOCK * 2];
    let block = std::time::Duration::from_secs_f64(MAX_BLOCK as f64 / sr);
    for _ in 0..(SR as usize * 3 / 2 / MAX_BLOCK) {
        let t = std::time::Instant::now();
        let mut b = AudioBuffer::new(&mut buf, 2).unwrap();
        engine.process(
            &mut b,
            &ProcessContext {
                events: &[],
                transport: Transport::default(),
            },
        );
        out.extend_from_slice(&buf);
        ctrl.sync(&p, &mut pool);
        // pace like a sound card so the plug-in's worker keeps up
        if let Some(rest) = block.checked_sub(t.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    let at = first_sound(&out);
    let expected = first_sound(&dry);
    assert!(
        at.abs_diff(expected) <= 2,
        "live onset {at}, dry {expected} (latency {lat})"
    );
    drop(engine);
    drop(ctrl);
}
