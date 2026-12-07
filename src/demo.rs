//! The demo song new users open with: drums, bass, pad, lead and an audio
//! texture, with sends, inserts and automation already set up.

use crate::params::{synth_preset, FxKind, InstrumentKind};
use crate::project::*;
use std::path::Path;

fn note(key: u8, start: f32, len: f32, velocity: f32) -> MidiNote {
    MidiNote {
        key,
        start,
        len,
        velocity,
    }
}

fn midi_clip(p: &mut Project, name: &str, start: f32, len: f32, notes: Vec<MidiNote>) -> Clip {
    Clip {
        id: p.id(),
        start,
        len,
        name: name.into(),
        muted: false,
        data: ClipData::Midi { notes },
    }
}

/// One bar of drums (4/4): kick, snare/clap, hats.
fn drum_bar(fill: bool) -> Vec<MidiNote> {
    let mut v = Vec::new();
    for b in [0.0, 1.5, 2.0, 2.75] {
        if !(b == 1.5 && fill) {
            v.push(note(36, b, 0.25, if b == 0.0 { 1.0 } else { 0.85 }));
        }
    }
    v.push(note(38, 1.0, 0.25, 0.9));
    v.push(note(39, 3.0, 0.25, 0.85));
    v.push(note(38, 3.0, 0.25, 0.7));
    for i in 0..8 {
        let b = i as f32 * 0.5;
        if i == 7 {
            v.push(note(46, b, 0.5, 0.7));
        } else {
            v.push(note(42, b, 0.25, if i % 2 == 0 { 0.75 } else { 0.5 }));
        }
    }
    if fill {
        for (i, k) in [50u8, 50, 45, 45].iter().enumerate() {
            v.push(note(*k, 2.0 + i as f32 * 0.5, 0.25, 0.8));
        }
    }
    v
}

const PROGRESSION: [[u8; 4]; 4] = [
    [57, 60, 64, 67], // Am7
    [53, 57, 60, 64], // Fmaj7
    [48, 55, 60, 64], // C
    [55, 59, 62, 67], // G
];

pub fn demo_project(media_dir: Option<&Path>) -> Project {
    let mut p = Project {
        name: "Demo Song".into(),
        bpm: 112.0,
        loop_on: false,
        loop_range: (0.0, 32.0),
        ..Project::default()
    };

    // drums
    let drums = p.add_track(TrackKind::Instrument, InstrumentKind::Drums, "Drums");
    let mut notes = Vec::new();
    for bar in 0..4 {
        for mut n in drum_bar(bar == 3) {
            n.start += bar as f32 * 4.0;
            notes.push(n);
        }
    }
    let c1 = midi_clip(&mut p, "Beat A", 0.0, 16.0, notes.clone());
    let c2 = midi_clip(&mut p, "Beat A", 16.0, 16.0, notes);
    let comp = p.id();
    if let Some(t) = p.track_mut(drums) {
        t.clips = vec![c1, c2];
        t.sends = [0.08, 0.0];
        t.volume_db = -2.0;
        t.inserts.push(Insert::new(comp, FxKind::Compressor).with(&[
            ("threshold_db", -14.0),
            ("ratio", 3.0),
            ("attack_ms", 8.0),
            ("release_ms", 120.0),
            ("makeup_db", 3.0),
        ]));
    }

    // bass
    let bass = p.add_track(TrackKind::Instrument, InstrumentKind::Synth, "Bass");
    let mut notes = Vec::new();
    for (bar, chord) in PROGRESSION.iter().enumerate() {
        let root = chord[0] - 24 + if chord[0] < 52 { 12 } else { 0 };
        for i in 0..8 {
            let k = if i == 6 { root + 12 } else { root };
            notes.push(note(
                k,
                bar as f32 * 4.0 + i as f32 * 0.5,
                0.4,
                if i % 2 == 0 { 0.95 } else { 0.7 },
            ));
        }
    }
    let c1 = midi_clip(&mut p, "Bassline", 0.0, 16.0, notes.clone());
    let c2 = midi_clip(&mut p, "Bassline", 16.0, 16.0, notes);
    if let Some(t) = p.track_mut(bass) {
        t.instrument.params = synth_preset("Fat Bass");
        t.clips = vec![c1, c2];
        t.volume_db = -4.0;
        if let Some(eq) = t.inserts.first_mut() {
            eq.params[2] = 3.0; // band 1 gain: a little low-shelf weight
            eq.params[1] = 80.0;
        }
    }

    // pad
    let pad = p.add_track(TrackKind::Instrument, InstrumentKind::Synth, "Pad");
    let mut notes = Vec::new();
    for (bar, chord) in PROGRESSION.iter().enumerate() {
        for k in chord {
            notes.push(note(*k, bar as f32 * 4.0, 3.9, 0.7));
        }
    }
    let c1 = midi_clip(&mut p, "Chords", 0.0, 16.0, notes.clone());
    let c2 = midi_clip(&mut p, "Chords", 16.0, 16.0, notes);
    let chorus = p.id();
    if let Some(t) = p.track_mut(pad) {
        t.instrument.params = synth_preset("Warm Pad");
        t.clips = vec![c1, c2];
        t.sends = [0.35, 0.0];
        t.volume_db = -7.0;
        t.pan = -0.15;
        t.inserts
            .push(Insert::new(chorus, FxKind::Chorus).with(&[("mix", 0.35), ("depth_ms", 4.0)]));
        t.show_automation = true;
        t.lane_mut(AutoTarget::Volume).points = vec![
            AutoPoint {
                beat: 0.0,
                value: volume_to_norm(-24.0),
            },
            AutoPoint {
                beat: 8.0,
                value: volume_to_norm(-7.0),
            },
            AutoPoint {
                beat: 28.0,
                value: volume_to_norm(-7.0),
            },
            AutoPoint {
                beat: 32.0,
                value: volume_to_norm(-14.0),
            },
        ];
    }

    // lead
    let lead = p.add_track(TrackKind::Instrument, InstrumentKind::Synth, "Lead");
    let melody: [(u8, f32, f32); 14] = [
        (76, 0.0, 1.0),
        (74, 1.0, 0.5),
        (72, 1.5, 0.5),
        (74, 2.0, 1.5),
        (69, 4.0, 1.0),
        (72, 5.0, 1.0),
        (74, 6.0, 1.5),
        (76, 8.0, 0.5),
        (79, 8.5, 1.0),
        (76, 9.5, 0.5),
        (74, 10.0, 2.0),
        (71, 12.0, 1.0),
        (74, 13.0, 1.0),
        (72, 14.0, 2.0),
    ];
    let notes: Vec<MidiNote> = melody
        .iter()
        .map(|(k, s, l)| note(*k, *s, *l * 0.95, 0.85))
        .collect();
    let c1 = midi_clip(&mut p, "Hook", 16.0, 16.0, notes);
    if let Some(t) = p.track_mut(lead) {
        t.instrument.params = synth_preset("Pluck");
        t.clips = vec![c1];
        t.sends = [0.22, 0.3];
        t.volume_db = -6.0;
        t.pan = 0.12;
    }

    // audio texture
    if let Some(dir) = media_dir {
        let path = dir.join("demo-texture.wav");
        if path.exists() || write_texture(&path, 112.0).is_ok() {
            let tex = p.add_track(TrackKind::Audio, InstrumentKind::None, "Texture");
            let id = p.id();
            if let Some(t) = p.track_mut(tex) {
                t.clips = vec![Clip {
                    id,
                    start: 0.0,
                    len: 32.0,
                    name: "demo-texture".into(),
                    muted: false,
                    data: ClipData::Audio {
                        source: path.to_string_lossy().into_owned(),
                        offset: 0.0,
                        gain_db: 0.0,
                    },
                }];
                t.volume_db = -10.0;
                t.sends = [0.2, 0.0];
                t.pan = 0.25;
            }
        }
    }

    p.markers = vec![
        Marker {
            beat: 0.0,
            name: "Intro".into(),
        },
        Marker {
            beat: 16.0,
            name: "Hook".into(),
        },
    ];
    p.loop_range = (16.0, 32.0);
    p
}

/// A soft, evolving noise-and-drone texture (synthesised, so no files ship with Plektos).
pub fn write_texture(path: &Path, bpm: f32) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let sr = 48_000u32;
    let secs = 32.0 * 60.0 / bpm;
    let n = (secs * sr as f32) as usize;
    let mut out = Vec::with_capacity(n * 2);
    let mut seed = 0x2545_F491u32;
    let (mut lp_l, mut lp_r, mut lp2_l, mut lp2_r) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let roots = [110.0f32, 87.31, 130.81, 98.0];
    let bar = 4.0 * 60.0 / bpm;
    for i in 0..n {
        let t = i as f32 / sr as f32;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 * 2.0 - 1.0
        };
        let (nl, nr) = (rnd(), rnd());
        let sweep = 0.02 + 0.06 * (0.5 + 0.5 * (t * 0.21).sin());
        lp_l += sweep * (nl - lp_l);
        lp_r += sweep * (nr - lp_r);
        lp2_l += sweep * (lp_l - lp2_l);
        lp2_r += sweep * (lp_r - lp2_r);
        let root = roots[((t / bar) as usize) % 4];
        let drone = ((t * root * std::f32::consts::TAU).sin() * 0.5
            + (t * root * 1.5 * std::f32::consts::TAU).sin() * 0.25)
            * (0.5 + 0.5 * (t * 0.7).sin());
        let env = (t / 3.0).min(1.0) * ((secs - t) / 2.0).clamp(0.0, 1.0);
        out.push((lp2_l * 2.2 + drone * 0.18) * env * 0.6);
        out.push((lp2_r * 2.2 + drone * 0.18) * env * 0.6);
    }
    crate::render::write_wav(path, sr, &out, crate::render::BitDepth::Int16)
}
