//! The song document: tracks, clips, notes, mixer, inserts and automation.
//!
//! Everything the user edits lives here and is saved as JSON. The audio engine
//! never sees this type directly: [`crate::engine::build_song`] turns it into an
//! immutable snapshot, and live controls (faders, knobs) are mirrored into
//! atomics every frame.

use crate::params::{FxKind, InstrumentKind};
use crate::plugins::{PluginRef, PluginStates};
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};

pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MidiNote {
    pub key: u8,
    /// Beats from the clip start.
    pub start: f32,
    pub len: f32,
    /// 0..=1
    pub velocity: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ClipData {
    Midi {
        notes: Vec<MidiNote>,
    },
    Audio {
        /// Path to a WAV file (relative paths resolve against the project folder).
        source: String,
        /// Seconds into the source where the clip starts.
        offset: f64,
        gain_db: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    /// Beats from the song start.
    pub start: f32,
    pub len: f32,
    pub name: String,
    #[serde(default)]
    pub muted: bool,
    pub data: ClipData,
}

impl Clip {
    pub fn end(&self) -> f32 {
        self.start + self.len
    }
    pub fn is_midi(&self) -> bool {
        matches!(self.data, ClipData::Midi { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TrackKind {
    Audio,
    Instrument,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Instrument {
    pub kind: InstrumentKind,
    pub params: Vec<f32>,
    /// Sample file for the sampler.
    #[serde(default)]
    pub sample: Option<String>,
    /// The CLAP/VST3 instrument, for `InstrumentKind::Plugin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginRef>,
}

impl Instrument {
    pub fn new(kind: InstrumentKind) -> Self {
        Self {
            kind,
            params: kind.defaults(),
            sample: None,
            plugin: None,
        }
    }
    pub fn plugin(r: PluginRef) -> Self {
        Self {
            kind: InstrumentKind::Plugin,
            params: Vec::new(),
            sample: None,
            plugin: Some(r),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Insert {
    pub id: u64,
    pub kind: FxKind,
    pub enabled: bool,
    pub params: Vec<f32>,
    /// The CLAP/VST3 effect, for `FxKind::Plugin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginRef>,
}

impl Insert {
    pub fn new(id: u64, kind: FxKind) -> Self {
        Self {
            id,
            kind,
            enabled: true,
            params: kind.defaults(),
            plugin: None,
        }
    }
    pub fn plugin(id: u64, r: PluginRef) -> Self {
        Self {
            id,
            kind: FxKind::Plugin,
            enabled: true,
            params: Vec::new(),
            plugin: Some(r),
        }
    }
    /// Display name.
    pub fn name(&self) -> String {
        match &self.plugin {
            Some(p) => p.name.clone(),
            None => self.kind.name().to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutoTarget {
    Volume,
    Pan,
    SendA,
    SendB,
}

impl AutoTarget {
    pub const ALL: [AutoTarget; 4] = [
        AutoTarget::Volume,
        AutoTarget::Pan,
        AutoTarget::SendA,
        AutoTarget::SendB,
    ];
    pub fn name(self) -> &'static str {
        match self {
            AutoTarget::Volume => "Volume",
            AutoTarget::Pan => "Pan",
            AutoTarget::SendA => "Send A",
            AutoTarget::SendB => "Send B",
        }
    }
    pub fn index(self) -> usize {
        self as usize
    }
    /// Normalised 0..=1 value of the track's current static setting.
    pub fn normalised(self, t: &Track) -> f32 {
        match self {
            AutoTarget::Volume => volume_to_norm(t.volume_db),
            AutoTarget::Pan => (t.pan + 1.0) * 0.5,
            AutoTarget::SendA => t.sends[0],
            AutoTarget::SendB => t.sends[1],
        }
    }
    pub fn format(self, v: f32) -> String {
        match self {
            AutoTarget::Volume => format!("{:+.1} dB", norm_to_volume(v)),
            AutoTarget::Pan => crate::ui::fmt_pan(v * 2.0 - 1.0),
            _ => format!("{:.0}%", v * 100.0),
        }
    }
}

/// Fader law used by volume automation: linear in dB from −60 to +6.
pub fn volume_to_norm(db: f32) -> f32 {
    ((db + 60.0) / 66.0).clamp(0.0, 1.0)
}
pub fn norm_to_volume(v: f32) -> f32 {
    v.clamp(0.0, 1.0) * 66.0 - 60.0
}

/// Automation breakpoint (crug's type, so lanes edit the project directly).
pub use crug::AutoPoint;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutoLane {
    pub target: AutoTarget,
    /// Saved as `[beat, value]` pairs.
    #[serde(with = "points_serde")]
    pub points: Vec<AutoPoint>,
}

mod points_serde {
    use super::AutoPoint;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(v: &[AutoPoint], s: S) -> Result<S::Ok, S::Error> {
        v.iter()
            .map(|p| [p.beat, p.value])
            .collect::<Vec<_>>()
            .serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<AutoPoint>, D::Error> {
        Ok(Vec::<[f32; 2]>::deserialize(d)?
            .into_iter()
            .map(|[beat, value]| AutoPoint { beat, value })
            .collect())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: u64,
    pub name: String,
    pub color: [u8; 3],
    pub kind: TrackKind,
    pub instrument: Instrument,
    pub clips: Vec<Clip>,
    pub volume_db: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub arm: bool,
    /// Hear the audio input through this (armed) track.
    #[serde(default)]
    pub monitor: bool,
    pub sends: [f32; 2],
    pub inserts: Vec<Insert>,
    #[serde(default)]
    pub automation: Vec<AutoLane>,
    #[serde(default)]
    pub show_automation: bool,
}

impl Track {
    pub fn lane(&self, t: AutoTarget) -> Option<&AutoLane> {
        self.automation.iter().find(|l| l.target == t)
    }
    pub fn lane_mut(&mut self, t: AutoTarget) -> &mut AutoLane {
        if let Some(i) = self.automation.iter().position(|l| l.target == t) {
            &mut self.automation[i]
        } else {
            self.automation.push(AutoLane {
                target: t,
                points: Vec::new(),
            });
            self.automation.sort_by_key(|l| l.target.index());
            let i = self
                .automation
                .iter()
                .position(|l| l.target == t)
                .unwrap_or(0);
            &mut self.automation[i]
        }
    }
    pub fn is_drums(&self) -> bool {
        self.instrument.kind == InstrumentKind::Drums
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReturnBus {
    pub name: String,
    pub fx: Vec<Insert>,
    pub volume_db: f32,
    pub mute: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Master {
    pub volume_db: f32,
    pub inserts: Vec<Insert>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub beat: f32,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub version: u32,
    pub name: String,
    pub bpm: f32,
    pub beats_per_bar: u32,
    pub loop_on: bool,
    pub loop_range: (f32, f32),
    pub metronome: bool,
    pub tracks: Vec<Track>,
    pub returns: Vec<ReturnBus>,
    pub master: Master,
    #[serde(default)]
    pub markers: Vec<Marker>,
    pub next_id: u64,
    /// Saved CLAP/VST3 state by slot key (see `plugins::instrument_key`/`insert_key`).
    #[serde(default, skip_serializing_if = "plugin_states_empty")]
    pub plugin_states: PluginStates,
}

fn plugin_states_empty(s: &PluginStates) -> bool {
    s.0.is_empty()
}

/// Track colours, cycled for new tracks.
pub const COLORS: [[u8; 3]; 10] = [
    [104, 118, 255],
    [255, 152, 54],
    [90, 220, 150],
    [236, 120, 226],
    [240, 210, 80],
    [80, 200, 240],
    [255, 100, 110],
    [164, 104, 255],
    [150, 220, 90],
    [255, 130, 180],
];

impl Default for Project {
    fn default() -> Self {
        let mut p = Self {
            version: FORMAT_VERSION,
            name: "Untitled".into(),
            bpm: 120.0,
            beats_per_bar: 4,
            loop_on: false,
            loop_range: (0.0, 16.0),
            metronome: false,
            tracks: Vec::new(),
            returns: Vec::new(),
            master: Master {
                volume_db: 0.0,
                inserts: Vec::new(),
            },
            markers: Vec::new(),
            next_id: 1,
            plugin_states: PluginStates::default(),
        };
        let r = p.id();
        let d = p.id();
        p.returns = vec![
            ReturnBus {
                name: "Reverb".into(),
                fx: vec![Insert::new(r, FxKind::Reverb).with(&[("mix", 1.0), ("rt60", 2.4)])],
                volume_db: -3.0,
                mute: false,
            },
            ReturnBus {
                name: "Delay".into(),
                fx: vec![Insert::new(d, FxKind::Delay).with(&[
                    ("mix", 1.0),
                    ("time_ms", 375.0),
                    ("feedback", 0.4),
                ])],
                volume_db: -6.0,
                mute: false,
            },
        ];
        let lim = p.id();
        p.master.inserts.push(Insert::new(lim, FxKind::Limiter));
        p
    }
}

impl Insert {
    /// Set named parameters (builder, for presets).
    pub fn with(mut self, values: &[(&str, f32)]) -> Self {
        let specs = self.kind.specs();
        for (name, v) in values {
            if let Some(i) = specs.iter().position(|s| s.id == *name) {
                self.params[i] = *v;
            }
        }
        self
    }
}

impl Project {
    /// A fresh unique id.
    pub fn id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn track(&self, id: u64) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }
    pub fn track_mut(&mut self, id: u64) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }
    /// (track index, clip index) of a clip id.
    pub fn find_clip(&self, id: u64) -> Option<(usize, usize)> {
        self.tracks
            .iter()
            .enumerate()
            .find_map(|(ti, t)| t.clips.iter().position(|c| c.id == id).map(|ci| (ti, ci)))
    }
    pub fn clip(&self, id: u64) -> Option<&Clip> {
        self.find_clip(id).map(|(t, c)| &self.tracks[t].clips[c])
    }
    pub fn clip_mut(&mut self, id: u64) -> Option<&mut Clip> {
        self.find_clip(id)
            .map(|(t, c)| &mut self.tracks[t].clips[c])
    }

    pub fn add_track(&mut self, kind: TrackKind, instrument: InstrumentKind, name: &str) -> u64 {
        let id = self.id();
        let color = COLORS[self.tracks.len() % COLORS.len()];
        let mut inserts = Vec::new();
        if kind == TrackKind::Instrument || kind == TrackKind::Audio {
            let eq = self.id();
            inserts.push(Insert::new(eq, FxKind::Eq));
        }
        self.tracks.push(Track {
            id,
            name: name.into(),
            color,
            kind,
            instrument: Instrument::new(if kind == TrackKind::Audio {
                InstrumentKind::None
            } else {
                instrument
            }),
            clips: Vec::new(),
            volume_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            arm: false,
            monitor: false,
            sends: [0.0, 0.0],
            inserts,
            automation: Vec::new(),
            show_automation: false,
        });
        id
    }

    /// End of the last clip, in beats.
    pub fn song_end(&self) -> f32 {
        self.tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .map(|c| c.end())
            .fold(0.0, f32::max)
    }

    pub fn seconds_per_beat(&self) -> f64 {
        60.0 / self.bpm.max(1.0) as f64
    }

    /// Hash of everything the engine snapshot depends on (not live mixer
    /// controls, which go through atomics). Cheap enough to run every frame.
    pub fn structure_hash(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.bpm.to_bits().hash(&mut h);
        for t in &self.tracks {
            t.id.hash(&mut h);
            t.kind.hash(&mut h);
            t.instrument.kind.hash(&mut h);
            t.instrument.sample.hash(&mut h);
            t.instrument.plugin.hash(&mut h);
            if t.instrument.kind == InstrumentKind::Sampler {
                // the sampler's root note is baked into its voice tuning
                t.instrument
                    .params
                    .first()
                    .map(|v| v.to_bits())
                    .hash(&mut h);
            }
            for c in &t.clips {
                c.id.hash(&mut h);
                c.start.to_bits().hash(&mut h);
                c.len.to_bits().hash(&mut h);
                c.muted.hash(&mut h);
                match &c.data {
                    ClipData::Midi { notes } => {
                        notes.len().hash(&mut h);
                        for n in notes {
                            n.key.hash(&mut h);
                            n.start.to_bits().hash(&mut h);
                            n.len.to_bits().hash(&mut h);
                            n.velocity.to_bits().hash(&mut h);
                        }
                    }
                    ClipData::Audio {
                        source,
                        offset,
                        gain_db,
                    } => {
                        source.hash(&mut h);
                        offset.to_bits().hash(&mut h);
                        gain_db.to_bits().hash(&mut h);
                    }
                }
            }
            for l in &t.automation {
                l.target.hash(&mut h);
                for p in &l.points {
                    p.beat.to_bits().hash(&mut h);
                    p.value.to_bits().hash(&mut h);
                }
            }
        }
        h.finish()
    }

    /// Hash of every insert chain's layout (ids and kinds, not values).
    pub fn chains_hash(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let chain = |c: &[Insert], h: &mut std::collections::hash_map::DefaultHasher| {
            c.len().hash(h);
            for i in c {
                i.id.hash(h);
                i.kind.hash(h);
            }
        };
        for t in &self.tracks {
            t.id.hash(&mut h);
            chain(&t.inserts, &mut h);
        }
        for r in &self.returns {
            chain(&r.fx, &mut h);
        }
        chain(&self.master.inserts, &mut h);
        h.finish()
    }

    /// Every audio file referenced by clips and samplers.
    pub fn media(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .tracks
            .iter()
            .flat_map(|t| {
                t.clips
                    .iter()
                    .filter_map(|c| match &c.data {
                        ClipData::Audio { source, .. } => Some(source.clone()),
                        _ => None,
                    })
                    .chain(t.instrument.sample.clone())
            })
            .collect();
        v.sort();
        v.dedup();
        v
    }
}
