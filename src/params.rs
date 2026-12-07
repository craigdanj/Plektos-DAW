//! Parameter tables for the built-in instruments and insert effects.
//!
//! Effects other than the EQ are Soniclaw [`AutomatedEffect`]s, and their
//! parameter lists are read from Soniclaw itself, so the UI always matches the
//! DSP. Instruments and the EQ are Plektos's own and are described here.

use serde::{Deserialize, Serialize};
use soniclaw::dsp::{AutomatedEffect, EffectKind};
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Continuous,
    /// Integer steps.
    Stepped,
    Choice(&'static [&'static str]),
    Toggle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParamSpec {
    pub id: String,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: String,
    pub log: bool,
    pub control: Control,
}

impl ParamSpec {
    fn new(id: &str, name: &str, min: f32, max: f32, default: f32, unit: &str) -> Self {
        let log = min > 0.0 && max / min >= 40.0 && matches!(unit, "Hz" | "ms" | "s");
        Self {
            id: id.into(),
            name: name.into(),
            min,
            max,
            default,
            unit: unit.into(),
            log,
            control: Control::Continuous,
        }
    }
    fn control(mut self, c: Control) -> Self {
        self.control = c;
        self
    }
    pub fn clamp(&self, v: f32) -> f32 {
        let v = if v.is_finite() { v } else { self.default };
        let v = v.clamp(self.min.min(self.max), self.max.max(self.min));
        match self.control {
            Control::Stepped | Control::Choice(_) => v.round(),
            Control::Toggle => {
                if v >= 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            Control::Continuous => v,
        }
    }
    /// Human-readable value.
    pub fn format(&self, v: f32) -> String {
        match self.control {
            Control::Choice(names) => names
                .get(v.round().max(0.0) as usize)
                .copied()
                .unwrap_or("?")
                .to_string(),
            Control::Toggle => if v >= 0.5 { "On" } else { "Off" }.into(),
            Control::Stepped => format!("{}{}", v.round(), suffix(&self.unit)),
            Control::Continuous => match self.unit.as_str() {
                "Hz" => crug::format_hz(v),
                "ms" if v >= 1000.0 => format!("{:.2} s", v / 1000.0),
                "ms" => format!("{v:.0} ms"),
                "s" if v < 1.0 => format!("{:.0} ms", v * 1000.0),
                "s" => format!("{v:.2} s"),
                "dB" => format!("{v:+.1} dB"),
                "%" => format!("{:.0}%", v * 100.0),
                "st" => format!("{v:+.1} st"),
                "ct" => format!("{v:+.0} ct"),
                u => {
                    if self.max - self.min <= 2.0 {
                        format!("{v:.2}{}", suffix(u))
                    } else {
                        format!("{v:.1}{}", suffix(u))
                    }
                }
            },
        }
    }
}

fn suffix(u: &str) -> String {
    if u.is_empty() {
        String::new()
    } else {
        format!(" {u}")
    }
}

// ---------------------------------------------------------------------------
// Effects
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FxKind {
    Eq,
    Compressor,
    Gate,
    Drive,
    Filter,
    Chorus,
    Phaser,
    Flanger,
    Delay,
    Reverb,
    Tremolo,
    AutoPan,
    Width,
    Transient,
    Limiter,
    /// A CLAP/VST3 effect (see `Insert::plugin`).
    Plugin,
}

impl FxKind {
    pub const ALL: [FxKind; 15] = [
        FxKind::Eq,
        FxKind::Compressor,
        FxKind::Gate,
        FxKind::Drive,
        FxKind::Filter,
        FxKind::Chorus,
        FxKind::Phaser,
        FxKind::Flanger,
        FxKind::Delay,
        FxKind::Reverb,
        FxKind::Tremolo,
        FxKind::AutoPan,
        FxKind::Width,
        FxKind::Transient,
        FxKind::Limiter,
    ];
    pub fn name(self) -> &'static str {
        match self {
            FxKind::Eq => "EQ",
            FxKind::Compressor => "Compressor",
            FxKind::Gate => "Gate",
            FxKind::Drive => "Drive",
            FxKind::Filter => "Ladder Filter",
            FxKind::Chorus => "Chorus",
            FxKind::Phaser => "Phaser",
            FxKind::Flanger => "Flanger",
            FxKind::Delay => "Delay",
            FxKind::Reverb => "Reverb",
            FxKind::Tremolo => "Tremolo",
            FxKind::AutoPan => "Auto-Pan",
            FxKind::Width => "Stereo Width",
            FxKind::Transient => "Transient Shaper",
            FxKind::Limiter => "Limiter",
            FxKind::Plugin => "Plug-in",
        }
    }
    /// The Soniclaw effect behind this insert (None = Plektos's own EQ).
    pub fn soniclaw(self) -> Option<EffectKind> {
        Some(match self {
            FxKind::Eq | FxKind::Plugin => return None,
            FxKind::Compressor => EffectKind::Compressor,
            FxKind::Gate => EffectKind::Gate,
            FxKind::Drive => EffectKind::Drive,
            FxKind::Filter => EffectKind::Ladder,
            FxKind::Chorus => EffectKind::Chorus,
            FxKind::Phaser => EffectKind::Phaser,
            FxKind::Flanger => EffectKind::Flanger,
            FxKind::Delay => EffectKind::Delay,
            FxKind::Reverb => EffectKind::FdnReverb,
            FxKind::Tremolo => EffectKind::Tremolo,
            FxKind::AutoPan => EffectKind::AutoPan,
            FxKind::Width => EffectKind::StereoWidth,
            FxKind::Transient => EffectKind::TransientShaper,
            FxKind::Limiter => EffectKind::Limiter,
        })
    }
    pub fn specs(self) -> &'static [ParamSpec] {
        static TABLE: OnceLock<HashMap<FxKind, Vec<ParamSpec>>> = OnceLock::new();
        TABLE
            .get_or_init(|| FxKind::ALL.iter().map(|k| (*k, k.build_specs())).collect())
            .get(&self)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }
    pub fn defaults(self) -> Vec<f32> {
        self.specs().iter().map(|s| s.default).collect()
    }
    fn build_specs(self) -> Vec<ParamSpec> {
        if self == FxKind::Plugin {
            return Vec::new();
        }
        match self.soniclaw() {
            None => eq_specs(),
            Some(kind) => {
                let Ok(fx) = AutomatedEffect::new(kind, "fx") else {
                    return Vec::new();
                };
                fx.parameters()
                    .iter()
                    .map(|p| {
                        let i = p.info();
                        let id = i.id.strip_prefix("fx.").unwrap_or(i.id);
                        let mut s = ParamSpec::new(id, i.name, i.min, i.max, i.default, i.unit);
                        if id == "mode" && kind == EffectKind::StateVariable {
                            s = s.control(Control::Choice(&["LP", "HP", "BP", "Notch"]));
                        }
                        if id.ends_with("mix") || id == "depth" {
                            s.unit = "%".into();
                        }
                        s
                    })
                    .collect()
            }
        }
    }
}

pub const EQ_BANDS: usize = 4;
pub const EQ_SHAPES: &[&str] = &[
    "Bell",
    "Low shelf",
    "High shelf",
    "Low cut",
    "High cut",
    "Notch",
];
/// Parameters per EQ band: shape, freq, gain, q, on.
pub const EQ_STRIDE: usize = 5;

fn eq_specs() -> Vec<ParamSpec> {
    let defaults = [(1.0, 90.0), (0.0, 400.0), (0.0, 2500.0), (2.0, 9000.0)];
    let mut v = Vec::new();
    for (b, (shape, freq)) in defaults.iter().enumerate() {
        let n = b + 1;
        v.push(
            ParamSpec::new(
                &format!("b{n}_shape"),
                &format!("Band {n} shape"),
                0.0,
                5.0,
                *shape,
                "",
            )
            .control(Control::Choice(EQ_SHAPES)),
        );
        v.push(ParamSpec::new(
            &format!("b{n}_freq"),
            &format!("Band {n} freq"),
            20.0,
            20000.0,
            *freq,
            "Hz",
        ));
        v.push(ParamSpec::new(
            &format!("b{n}_gain"),
            &format!("Band {n} gain"),
            -18.0,
            18.0,
            0.0,
            "dB",
        ));
        v.push(ParamSpec::new(
            &format!("b{n}_q"),
            &format!("Band {n} Q"),
            0.1,
            10.0,
            0.9,
            "",
        ));
        v.push(
            ParamSpec::new(
                &format!("b{n}_on"),
                &format!("Band {n} on"),
                0.0,
                1.0,
                1.0,
                "",
            )
            .control(Control::Toggle),
        );
    }
    v.push(ParamSpec::new("output", "Output", -18.0, 18.0, 0.0, "dB"));
    v
}

// ---------------------------------------------------------------------------
// Instruments
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InstrumentKind {
    /// Audio tracks.
    None,
    Synth,
    Drums,
    Sampler,
    /// A CLAP/VST3 instrument (see `Instrument::plugin`).
    Plugin,
}

pub const WAVES: &[&str] = &["Saw", "Square", "Sine", "Triangle"];
pub const DRUM_VOICES: [(&str, u8); 8] = [
    ("Kick", 36),
    ("Snare", 38),
    ("Clap", 39),
    ("Closed hat", 42),
    ("Open hat", 46),
    ("Low tom", 45),
    ("High tom", 50),
    ("Crash", 49),
];
/// Parameters per drum voice: level, tune, decay, tone.
pub const DRUM_STRIDE: usize = 4;

impl InstrumentKind {
    pub fn name(self) -> &'static str {
        match self {
            InstrumentKind::None => "Audio",
            InstrumentKind::Synth => "Poly Synth",
            InstrumentKind::Drums => "Drum Machine",
            InstrumentKind::Sampler => "Sampler",
            InstrumentKind::Plugin => "Plug-in",
        }
    }
    pub fn specs(self) -> &'static [ParamSpec] {
        static TABLE: OnceLock<HashMap<InstrumentKind, Vec<ParamSpec>>> = OnceLock::new();
        TABLE
            .get_or_init(|| {
                [
                    InstrumentKind::None,
                    InstrumentKind::Synth,
                    InstrumentKind::Drums,
                    InstrumentKind::Sampler,
                ]
                .iter()
                .map(|k| (*k, k.build_specs()))
                .collect()
            })
            .get(&self)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }
    pub fn defaults(self) -> Vec<f32> {
        self.specs().iter().map(|s| s.default).collect()
    }
    fn build_specs(self) -> Vec<ParamSpec> {
        match self {
            InstrumentKind::None | InstrumentKind::Plugin => Vec::new(),
            InstrumentKind::Synth => vec![
                ParamSpec::new("osc1", "Osc 1", 0.0, 3.0, 0.0, "").control(Control::Choice(WAVES)),
                ParamSpec::new("osc2", "Osc 2", 0.0, 3.0, 0.0, "").control(Control::Choice(WAVES)),
                ParamSpec::new("osc2_semi", "Osc 2 pitch", -24.0, 24.0, 0.0, "st")
                    .control(Control::Stepped),
                ParamSpec::new("osc2_fine", "Osc 2 fine", -50.0, 50.0, 7.0, "ct"),
                ParamSpec::new("mix", "Osc mix", 0.0, 1.0, 0.5, "%"),
                ParamSpec::new("sub", "Sub", 0.0, 1.0, 0.0, "%"),
                ParamSpec::new("noise", "Noise", 0.0, 1.0, 0.0, "%"),
                ParamSpec::new("cutoff", "Cutoff", 30.0, 18000.0, 2400.0, "Hz"),
                ParamSpec::new("reso", "Resonance", 0.0, 0.95, 0.2, ""),
                ParamSpec::new("env_amt", "Env amount", -1.0, 1.0, 0.35, ""),
                ParamSpec::new("keytrack", "Key track", 0.0, 1.0, 0.5, "%"),
                ParamSpec::new("amp_a", "Attack", 0.001, 5.0, 0.004, "s"),
                ParamSpec::new("amp_d", "Decay", 0.005, 5.0, 0.3, "s"),
                ParamSpec::new("amp_s", "Sustain", 0.0, 1.0, 0.7, "%"),
                ParamSpec::new("amp_r", "Release", 0.005, 8.0, 0.25, "s"),
                ParamSpec::new("flt_a", "F. attack", 0.001, 5.0, 0.004, "s"),
                ParamSpec::new("flt_d", "F. decay", 0.005, 5.0, 0.4, "s"),
                ParamSpec::new("flt_s", "F. sustain", 0.0, 1.0, 0.2, "%"),
                ParamSpec::new("flt_r", "F. release", 0.005, 8.0, 0.3, "s"),
                ParamSpec::new("lfo_rate", "LFO rate", 0.05, 20.0, 5.0, "Hz"),
                ParamSpec::new("vibrato", "Vibrato", 0.0, 1.0, 0.0, "%"),
                ParamSpec::new("lfo_cutoff", "LFO cutoff", 0.0, 1.0, 0.0, "%"),
                ParamSpec::new("glide", "Glide", 0.0, 1.0, 0.0, "s"),
                ParamSpec::new("vel", "Velocity", 0.0, 1.0, 0.6, "%"),
                ParamSpec::new("level", "Level", 0.0, 1.0, 0.6, "%"),
            ],
            InstrumentKind::Drums => {
                let mut v = Vec::new();
                for (name, _) in DRUM_VOICES {
                    let id = name.to_lowercase().replace(' ', "_");
                    v.push(ParamSpec::new(
                        &format!("{id}_level"),
                        &format!("{name} level"),
                        0.0,
                        1.0,
                        0.8,
                        "%",
                    ));
                    v.push(ParamSpec::new(
                        &format!("{id}_tune"),
                        &format!("{name} tune"),
                        -12.0,
                        12.0,
                        0.0,
                        "st",
                    ));
                    v.push(ParamSpec::new(
                        &format!("{id}_decay"),
                        &format!("{name} decay"),
                        0.2,
                        3.0,
                        1.0,
                        "×",
                    ));
                    v.push(ParamSpec::new(
                        &format!("{id}_tone"),
                        &format!("{name} tone"),
                        0.0,
                        1.0,
                        0.5,
                        "%",
                    ));
                }
                v.push(ParamSpec::new("drive", "Drive", 0.0, 1.0, 0.15, "%"));
                v.push(ParamSpec::new("level", "Level", 0.0, 1.0, 0.8, "%"));
                v
            }
            InstrumentKind::Sampler => vec![
                ParamSpec::new("root", "Root note", 0.0, 127.0, 60.0, "").control(Control::Stepped),
                ParamSpec::new("level", "Level", 0.0, 1.0, 0.8, "%"),
            ],
        }
    }
}

/// Named sounds for the poly synth.
pub fn synth_presets() -> Vec<(&'static str, Vec<(&'static str, f32)>)> {
    vec![
        ("Init", vec![]),
        (
            "Warm Pad",
            vec![
                ("osc1", 0.0),
                ("osc2", 0.0),
                ("osc2_fine", 12.0),
                ("cutoff", 1400.0),
                ("reso", 0.15),
                ("env_amt", 0.2),
                ("amp_a", 0.6),
                ("amp_d", 1.2),
                ("amp_s", 0.8),
                ("amp_r", 1.6),
                ("flt_a", 0.8),
                ("flt_d", 1.5),
                ("lfo_cutoff", 0.15),
                ("lfo_rate", 0.3),
                ("level", 0.45),
            ],
        ),
        (
            "Fat Bass",
            vec![
                ("osc1", 0.0),
                ("osc2", 1.0),
                ("osc2_semi", -12.0),
                ("osc2_fine", 4.0),
                ("sub", 0.6),
                ("cutoff", 380.0),
                ("reso", 0.35),
                ("env_amt", 0.55),
                ("amp_a", 0.002),
                ("amp_d", 0.25),
                ("amp_s", 0.8),
                ("amp_r", 0.08),
                ("flt_d", 0.22),
                ("flt_s", 0.1),
                ("glide", 0.04),
                ("level", 0.6),
            ],
        ),
        (
            "Pluck",
            vec![
                ("osc1", 1.0),
                ("osc2", 0.0),
                ("osc2_fine", 9.0),
                ("cutoff", 900.0),
                ("reso", 0.3),
                ("env_amt", 0.7),
                ("amp_a", 0.001),
                ("amp_d", 0.45),
                ("amp_s", 0.0),
                ("amp_r", 0.3),
                ("flt_d", 0.25),
                ("flt_s", 0.0),
                ("level", 0.55),
            ],
        ),
        (
            "Lead",
            vec![
                ("osc1", 0.0),
                ("osc2", 1.0),
                ("osc2_semi", 12.0),
                ("osc2_fine", 3.0),
                ("mix", 0.35),
                ("cutoff", 3200.0),
                ("reso", 0.4),
                ("env_amt", 0.3),
                ("amp_s", 0.85),
                ("vibrato", 0.18),
                ("lfo_rate", 5.5),
                ("glide", 0.06),
                ("level", 0.5),
            ],
        ),
        (
            "Soft Keys",
            vec![
                ("osc1", 3.0),
                ("osc2", 2.0),
                ("osc2_semi", 12.0),
                ("mix", 0.3),
                ("cutoff", 2600.0),
                ("reso", 0.05),
                ("env_amt", 0.25),
                ("amp_a", 0.003),
                ("amp_d", 1.4),
                ("amp_s", 0.25),
                ("amp_r", 0.5),
                ("flt_d", 0.8),
                ("level", 0.6),
            ],
        ),
    ]
}

/// Apply a named preset on top of the synth defaults.
pub fn synth_preset(name: &str) -> Vec<f32> {
    let specs = InstrumentKind::Synth.specs();
    let mut v = InstrumentKind::Synth.defaults();
    if let Some((_, values)) = synth_presets().into_iter().find(|(n, _)| *n == name) {
        for (id, x) in values {
            if let Some(i) = specs.iter().position(|s| s.id == id) {
                v[i] = x;
            }
        }
    }
    v
}

/// Index of a parameter id in a spec table.
pub fn index_of(specs: &[ParamSpec], id: &str) -> usize {
    specs.iter().position(|s| s.id == id).unwrap_or(0)
}
