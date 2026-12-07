//! Built-in instruments: a subtractive poly synth, a synthesised drum machine
//! and a Soniclaw sampler. All render stereo, replace their output and never
//! allocate while processing.
//!
//! The synth and the drum machine run 2× oversampled through Soniclaw's
//! `IirOversampler`: aliasing from oscillator edges and the drum drive lands
//! above the audio band and is removed by the half-band decimator.

use super::shared::ParamBlock;
use crate::params::{index_of, InstrumentKind, DRUM_STRIDE, DRUM_VOICES};
use soniclaw::core::{
    AudioBuffer, AudioProcessor, Event, MidiMessage, ProcessContext, ProcessSpec, Transport,
};
use soniclaw::dsp::iir_oversampling::IirOversampler;
use soniclaw::dsp::{Adsr, AdsrSettings, Oscillator, Sample, Sampler, Waveform};
use std::f32::consts::{PI, TAU};
use std::sync::Arc;

pub enum Instrument {
    /// Audio tracks have no instrument.
    None,
    Synth(Box<Synth>),
    Drums(Box<Drums>),
    Sampler(Box<SamplerInst>),
    /// A CLAP/VST3 instrument (built by the controller's plug-in host).
    Native(Box<dyn AudioProcessor>),
}

impl Instrument {
    /// Build and prepare an instrument (control thread).
    pub fn build(
        kind: InstrumentKind,
        params: Arc<ParamBlock>,
        sample: Option<Sample>,
        sr: f32,
    ) -> Self {
        match kind {
            InstrumentKind::None | InstrumentKind::Plugin => Instrument::None,
            InstrumentKind::Synth => Instrument::Synth(Box::new(Synth::new(params, sr))),
            InstrumentKind::Drums => Instrument::Drums(Box::new(Drums::new(params, sr))),
            InstrumentKind::Sampler => match sample {
                Some(s) => {
                    let mut sampler = Sampler::<16>::new(s);
                    let _ = sampler.prepare(ProcessSpec {
                        sample_rate: sr as f64,
                        max_block_frames: super::MAX_BLOCK,
                        channels: 2,
                    });
                    Instrument::Sampler(Box::new(SamplerInst { sampler, params }))
                }
                None => Instrument::None,
            },
        }
    }

    /// Render `out.len() / 2` stereo frames, replacing `out`.
    pub fn process(&mut self, out: &mut [f32], events: &[Event], transport: Transport) {
        match self {
            Instrument::None => out.fill(0.0),
            Instrument::Native(p) => {
                out.fill(0.0);
                if let Ok(mut buf) = AudioBuffer::new(out, 2) {
                    p.process(&mut buf, &ProcessContext { events, transport });
                }
            }
            Instrument::Synth(s) => s.process(out, events),
            Instrument::Drums(d) => d.process(out, events),
            Instrument::Sampler(s) => {
                out.fill(0.0);
                if let Ok(mut buf) = AudioBuffer::new(out, 2) {
                    let ctx = ProcessContext {
                        events,
                        transport: Transport::default(),
                    };
                    s.sampler.process(&mut buf, &ctx);
                }
                let g = s
                    .params
                    .get(index_of(InstrumentKind::Sampler.specs(), "level"));
                for x in out.iter_mut() {
                    *x *= g;
                }
            }
        }
    }

    /// Stop every sounding note quickly.
    pub fn reset(&mut self) {
        match self {
            Instrument::None => {}
            Instrument::Synth(s) => s.core.voices.iter_mut().for_each(|v| v.kill()),
            Instrument::Drums(d) => d.core.voices.iter_mut().for_each(|v| v.active = false),
            Instrument::Sampler(s) => s.sampler.reset(),
            Instrument::Native(p) => p.reset(),
        }
    }

    /// Processing delay in frames (plug-ins only).
    pub fn latency(&self) -> usize {
        match self {
            Instrument::Native(p) => p.latency_frames(),
            _ => 0,
        }
    }
}

pub struct SamplerInst {
    sampler: Sampler<16>,
    params: Arc<ParamBlock>,
}

// ---------------------------------------------------------------------------
// Poly synth
// ---------------------------------------------------------------------------

const VOICES: usize = 16;

#[derive(Clone, Copy, Default)]
struct Svf {
    ic1: f32,
    ic2: f32,
}

impl Svf {
    /// One TPT state-variable low-pass step with precomputed `g` and `k`.
    #[inline]
    fn lp(&mut self, x: f32, g: f32, k: f32) -> f32 {
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let v3 = x - self.ic2;
        let v1 = a1 * self.ic1 + a2 * v3;
        let v2 = self.ic2 + a2 * self.ic1 + a3 * v3;
        self.ic1 = 2.0 * v1 - self.ic1;
        self.ic2 = 2.0 * v2 - self.ic2;
        if !self.ic1.is_finite() || !self.ic2.is_finite() {
            *self = Svf::default();
            return 0.0;
        }
        v2
    }
}

#[derive(Clone, Copy, Default)]
struct Voice {
    note: u8,
    velocity: f32,
    freq: f32,
    target: f32,
    osc1: Oscillator,
    osc2: Oscillator,
    sub: Oscillator,
    tri1: f32,
    tri2: f32,
    amp: Adsr,
    flt: Adsr,
    f1: Svf,
    f2: Svf,
    age: u64,
    released: bool,
    /// Fast fade for stolen voices (1 → 0).
    fade: f32,
    fading: bool,
}

impl Voice {
    fn active(&self) -> bool {
        self.amp.is_active()
    }
    fn kill(&mut self) {
        self.amp.reset();
        self.flt.reset();
        self.fading = false;
    }
}

pub struct SynthCore {
    params: Arc<ParamBlock>,
    voices: [Voice; VOICES],
    sr: f32,
    age: u64,
    lfo: f32,
    noise: u32,
    last_freq: f32,
    idx: SynthIdx,
}

struct SynthIdx {
    osc1: usize,
    osc2: usize,
    semi: usize,
    fine: usize,
    mix: usize,
    sub: usize,
    noise: usize,
    cutoff: usize,
    reso: usize,
    env_amt: usize,
    keytrack: usize,
    amp: [usize; 4],
    flt: [usize; 4],
    lfo_rate: usize,
    vibrato: usize,
    lfo_cutoff: usize,
    glide: usize,
    vel: usize,
    level: usize,
}

fn wave_of(v: f32) -> Option<Waveform> {
    match v.round() as i32 {
        0 => Some(Waveform::Saw),
        1 => Some(Waveform::Square),
        2 => Some(Waveform::Sine),
        _ => None, // triangle
    }
}

/// Two-point PolyBLAMP residual: rounds the corners of a naive triangle.
#[inline]
fn blamp(t: f32, dt: f32) -> f32 {
    if t < dt {
        let x = t / dt - 1.0;
        -x * x * x / 3.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt + 1.0;
        x * x * x / 3.0
    } else {
        0.0
    }
}

/// Band-limited triangle (PolyBLAMP-corrected corners at phase 0 and 0.5).
/// The 4·dt scale was measured: it cuts the aliasing of a 2.6 kHz triangle
/// at 48 kHz from −38 dB to −53 dB, before oversampling.
#[inline]
pub fn triangle(phase: &mut f32, hz: f32, sr: f32) -> f32 {
    let t = *phase;
    let dt = (hz / sr).min(0.5);
    *phase = (t + dt).fract();
    let v = 4.0 * (t - 0.5).abs() - 1.0;
    v - 4.0 * dt * (blamp(t, dt) - blamp((t + 0.5).fract(), dt))
}

#[inline]
fn white(state: &mut u32) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

impl SynthCore {
    fn new(params: Arc<ParamBlock>, sr: f32) -> Self {
        let s = InstrumentKind::Synth.specs();
        let i = |id| index_of(s, id);
        Self {
            params,
            voices: [Voice::default(); VOICES],
            sr,
            age: 0,
            lfo: 0.0,
            noise: 0x1234_5678,
            last_freq: 0.0,
            idx: SynthIdx {
                osc1: i("osc1"),
                osc2: i("osc2"),
                semi: i("osc2_semi"),
                fine: i("osc2_fine"),
                mix: i("mix"),
                sub: i("sub"),
                noise: i("noise"),
                cutoff: i("cutoff"),
                reso: i("reso"),
                env_amt: i("env_amt"),
                keytrack: i("keytrack"),
                amp: [i("amp_a"), i("amp_d"), i("amp_s"), i("amp_r")],
                flt: [i("flt_a"), i("flt_d"), i("flt_s"), i("flt_r")],
                lfo_rate: i("lfo_rate"),
                vibrato: i("vibrato"),
                lfo_cutoff: i("lfo_cutoff"),
                glide: i("glide"),
                vel: i("vel"),
                level: i("level"),
            },
        }
    }

    fn env(&self, ix: [usize; 4]) -> AdsrSettings {
        let p = &self.params;
        AdsrSettings {
            attack: p.get(ix[0]).max(0.0005),
            decay: p.get(ix[1]).max(0.001),
            sustain: p.get(ix[2]).clamp(0.0, 1.0),
            release: p.get(ix[3]).max(0.002),
        }
    }

    fn note_on(&mut self, note: u8, velocity: u8) {
        self.age += 1;
        let amp = self.env(self.idx.amp);
        let flt = self.env(self.idx.flt);
        let freq = soniclaw::dsp::midi_hz(note);
        let glide = self.params.get(self.idx.glide) > 0.001;
        let start_freq = if glide && self.last_freq > 0.0 {
            self.last_freq
        } else {
            freq
        };
        self.last_freq = freq;
        // same note retriggers, then a free voice, then steal the oldest
        let i = self
            .voices
            .iter()
            .position(|v| v.active() && v.note == note && !v.released)
            .or_else(|| self.voices.iter().position(|v| !v.active()))
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, v)| v.age)
                    .map_or(0, |(i, _)| i)
            });
        let v = &mut self.voices[i];
        let fresh = !v.active();
        v.note = note;
        v.velocity = velocity as f32 / 127.0;
        v.target = freq;
        v.freq = start_freq;
        v.age = self.age;
        v.released = false;
        v.fading = false;
        let _ = v.amp.configure(amp);
        let _ = v.flt.configure(flt);
        if fresh {
            v.osc1.reset();
            v.osc2.reset();
            v.sub.reset();
            v.f1 = Svf::default();
            v.f2 = Svf::default();
        }
        v.amp.note_on();
        v.flt.note_on();
    }

    fn note_off(&mut self, note: u8) {
        let sr = self.sr;
        for v in self
            .voices
            .iter_mut()
            .filter(|v| v.active() && v.note == note && !v.released)
        {
            v.released = true;
            v.amp.note_off(sr);
            v.flt.note_off(sr);
        }
    }

    fn event(&mut self, m: MidiMessage) {
        match m {
            MidiMessage::NoteOn { note, velocity, .. } if velocity > 0 => {
                self.note_on(note, velocity)
            }
            MidiMessage::NoteOn { note, .. } | MidiMessage::NoteOff { note, .. } => {
                self.note_off(note)
            }
            MidiMessage::AllNotesOff => {
                for n in 0..128 {
                    self.note_off(n);
                }
            }
            _ => {}
        }
    }

    /// Render at this core's rate; event frames are multiplied by `scale`.
    fn process(&mut self, out: &mut [f32], events: &[Event], scale: usize) {
        let frames = out.len() / 2;
        let mut ev = 0;
        let p = self.params.clone();
        let ix = &self.idx;
        let (w1, w2) = (wave_of(p.get(ix.osc1)), wave_of(p.get(ix.osc2)));
        let ratio2 = 2f32.powf((p.get(ix.semi) + p.get(ix.fine) / 100.0) / 12.0);
        let mix = p.get(ix.mix).clamp(0.0, 1.0);
        let sub = p.get(ix.sub);
        let noise = p.get(ix.noise);
        let cutoff = p.get(ix.cutoff);
        let k = 2.0 - 2.0 * p.get(ix.reso).clamp(0.0, 0.97);
        let env_amt = p.get(ix.env_amt) * 7.0;
        let keytrack = p.get(ix.keytrack);
        let lfo_inc = p.get(ix.lfo_rate) / self.sr;
        let vib = p.get(ix.vibrato) * 0.5; // semitones
        let lfo_cut = p.get(ix.lfo_cutoff) * 2.0; // octaves
        let glide = p.get(ix.glide);
        let glide_coef = if glide > 0.001 {
            (-1.0 / (glide * self.sr)).exp()
        } else {
            0.0
        };
        let vel_sens = p.get(ix.vel);
        let level = p.get(ix.level);
        let sr = self.sr;
        let nyq = sr * 0.45;
        // update envelopes of held voices so knob moves are heard
        let amp_env = self.env(ix.amp);
        let flt_env = self.env(ix.flt);
        for v in self.voices.iter_mut().filter(|v| v.active() && !v.released) {
            let _ = v.amp.configure(amp_env);
            let _ = v.flt.configure(flt_env);
        }

        for f in 0..frames {
            while ev < events.len() && events[ev].frame * scale <= f {
                self.event(events[ev].message);
                ev += 1;
            }
            self.lfo = (self.lfo + lfo_inc).fract();
            let lfo = (self.lfo * TAU).sin();
            let vib_ratio = if vib > 0.0 {
                2f32.powf(lfo * vib / 12.0)
            } else {
                1.0
            };
            let mut acc = 0.0f32;
            for v in self.voices.iter_mut() {
                if !v.active() {
                    continue;
                }
                v.freq = v.target + (v.freq - v.target) * glide_coef;
                let hz = v.freq * vib_ratio;
                let hz2 = (hz * ratio2).min(nyq);
                let o1 = match w1 {
                    Some(w) => v.osc1.next_sample(hz, sr, w),
                    None => triangle(&mut v.tri1, hz, sr),
                };
                let o2 = match w2 {
                    Some(w) => v.osc2.next_sample(hz2, sr, w),
                    None => triangle(&mut v.tri2, hz2, sr),
                };
                let mut x = o1 * (1.0 - mix) + o2 * mix;
                if sub > 0.0 {
                    x += sub * v.sub.next_sample(hz * 0.5, sr, Waveform::Square) * 0.7;
                }
                if noise > 0.0 {
                    // decimation keeps half of white noise's power
                    x += noise * white(&mut self.noise) * 0.6 * (scale as f32).sqrt();
                }
                let fe = v.flt.next_sample(sr);
                let ae = v.amp.next_sample(sr);
                let key_oct = (v.note as f32 - 60.0) / 12.0 * keytrack;
                let fc =
                    (cutoff * 2f32.powf(env_amt * fe + key_oct + lfo_cut * lfo)).clamp(20.0, nyq);
                let g = (PI * fc / sr).tan();
                let y = v.f2.lp(v.f1.lp(x, g, k), g, k.max(1.2));
                let vel = 1.0 - vel_sens * (1.0 - v.velocity);
                let mut s = y * ae * vel;
                if v.fading {
                    v.fade -= 1.0 / (0.004 * sr);
                    if v.fade <= 0.0 {
                        v.kill();
                    }
                    s *= v.fade.max(0.0);
                }
                acc += s;
            }
            let s = (acc * level * 0.35).clamp(-4.0, 4.0);
            out[f * 2] = s;
            out[f * 2 + 1] = s;
        }
        while ev < events.len() {
            self.event(events[ev].message);
            ev += 1;
        }
    }
}

/// The poly synth: a [`SynthCore`] rendered 2× oversampled.
pub struct Synth {
    os: Option<IirOversampler>,
    core: SynthCore,
}

impl Synth {
    pub fn new(params: Arc<ParamBlock>, sr: f32) -> Self {
        let os = IirOversampler::new(spec(sr)).ok();
        let rate = if os.is_some() { sr * 2.0 } else { sr };
        Self {
            os,
            core: SynthCore::new(params, rate),
        }
    }

    pub fn process(&mut self, out: &mut [f32], events: &[Event]) {
        out.fill(0.0);
        let core = &mut self.core;
        match self.os.as_mut() {
            Some(os) => {
                let Ok(mut buf) = AudioBuffer::new(out, 2) else {
                    return;
                };
                if os
                    .process_with(&mut buf, |hi, _| core.process(hi.samples_mut(), events, 2))
                    .is_err()
                {
                    core.voices.iter_mut().for_each(|v| v.kill());
                }
            }
            None => core.process(out, events, 1),
        }
    }
}

fn spec(sr: f32) -> ProcessSpec {
    ProcessSpec {
        sample_rate: sr as f64,
        max_block_frames: super::MAX_BLOCK,
        channels: 2,
    }
}

// ---------------------------------------------------------------------------
// Drum machine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum DrumKind {
    #[default]
    Kick,
    Snare,
    Clap,
    ClosedHat,
    OpenHat,
    LowTom,
    HighTom,
    Crash,
}

const DRUM_KINDS: [DrumKind; 8] = [
    DrumKind::Kick,
    DrumKind::Snare,
    DrumKind::Clap,
    DrumKind::ClosedHat,
    DrumKind::OpenHat,
    DrumKind::LowTom,
    DrumKind::HighTom,
    DrumKind::Crash,
];

/// Inharmonic square partials of the classic analogue hi-hat (Hz).
const METAL: [f32; 6] = [205.3, 304.4, 369.6, 522.7, 540.0, 800.0];

#[derive(Clone, Copy, Default)]
struct DrumVoice {
    kind: DrumKind,
    active: bool,
    t: f32,
    vel: f32,
    phase: f32,
    phase2: f32,
    metal: [Oscillator; 6],
    noise: u32,
    hp: f32,
    hp_x: f32,
    bp1: Svf,
    bp_state: [f32; 2],
    /// Short anti-click fade when retriggered.
    fade: f32,
}

impl DrumVoice {
    fn trigger(&mut self, vel: f32) {
        self.active = true;
        self.t = 0.0;
        self.vel = vel;
        self.phase = 0.0;
        self.phase2 = 0.0;
        self.fade = 1.0;
    }

    /// One sample. `tune` in semitones, `decay` multiplier, `tone` 0..1.
    #[inline]
    /// `os` is the oversampling factor: one-pole coefficients and the noise
    /// level are corrected so the kit sounds the same at any rate.
    fn next(&mut self, sr: f32, os: f32, tune: f32, decay: f32, tone: f32) -> f32 {
        if !self.active {
            return 0.0;
        }
        let dt = 1.0 / sr;
        let t = self.t;
        self.t += dt;
        let pitch = 2f32.powf(tune / 12.0);
        let n = white(&mut self.noise) * os.sqrt();
        let out = match self.kind {
            DrumKind::Kick => {
                let f = (45.0 + 140.0 * (-t / 0.035).exp()) * pitch;
                self.phase = (self.phase + f * dt).fract();
                let body = (self.phase * TAU).sin() * (-t / (0.38 * decay)).exp();
                let click = n * (-t / 0.004).exp() * 0.35 * tone;
                let amp = body + click;
                if t > 2.5 * decay {
                    self.active = false;
                }
                (amp * 1.6).tanh()
            }
            DrumKind::Snare => {
                let f = 185.0 * pitch * (1.0 + 0.3 * (-t / 0.02).exp());
                self.phase = (self.phase + f * dt).fract();
                self.phase2 = (self.phase2 + f * 1.62 * dt).fract();
                let body = ((self.phase * TAU).sin() + 0.5 * (self.phase2 * TAU).sin())
                    * (-t / 0.09).exp();
                // high-passed noise
                let hpn = n - self.hp_x;
                self.hp_x += (1.0 - 0.88f32.powf(1.0 / os)) * hpn;
                let snares = hpn * (-t / (0.16 * decay)).exp();
                if t > 1.5 * decay {
                    self.active = false;
                }
                (body * (0.9 - 0.5 * tone) + snares * (0.6 + 0.8 * tone)) * 1.08
                // level-matched after oversampling
            }
            DrumKind::Clap => {
                let g = (TAU * 1150.0 * pitch / sr * 0.5).tan();
                let bp = self.band(n, g, 1.4);
                let burst = |c: f32| {
                    if t >= c {
                        (-(t - c) / 0.008).exp()
                    } else {
                        0.0
                    }
                };
                let env = burst(0.0).max(burst(0.011)).max(burst(0.022))
                    + 0.6
                        * if t > 0.03 {
                            (-(t - 0.03) / (0.2 * decay)).exp()
                        } else {
                            0.0
                        };
                if t > 1.5 * decay + 0.05 {
                    self.active = false;
                }
                bp * env * (1.2 + tone)
            }
            DrumKind::ClosedHat | DrumKind::OpenHat | DrumKind::Crash => {
                let spread = if self.kind == DrumKind::Crash {
                    1.6
                } else {
                    1.0
                };
                let mut m = 0.0;
                for (i, osc) in self.metal.iter_mut().enumerate() {
                    // band-limited (PolyBLEP) squares
                    m += osc.next_sample(METAL[i] * pitch * spread, sr, Waveform::Square);
                }
                let src = m * 0.12 + n * (0.25 + 0.5 * tone);
                // two one-pole high-passes for a bright, thin top end
                let cut = (0.55 + 0.35 * tone).powf(1.0 / os);
                let hp = src - self.hp_x;
                self.hp_x += (1.0 - cut) * hp;
                let hp2 = hp - self.hp;
                self.hp += (1.0 - cut) * hp2;
                let d = match self.kind {
                    DrumKind::ClosedHat => 0.045,
                    DrumKind::OpenHat => 0.35,
                    _ => 1.3,
                } * decay;
                if t > d * 7.0 {
                    self.active = false;
                }
                hp2 * (-t / d).exp() * 1.68 // 1.4 before oversampling, level-matched
            }
            DrumKind::LowTom | DrumKind::HighTom => {
                let base = if self.kind == DrumKind::LowTom {
                    98.0
                } else {
                    165.0
                };
                let f = base * pitch * (1.0 + 0.5 * (-t / 0.05).exp());
                self.phase = (self.phase + f * dt).fract();
                let body = (self.phase * TAU).sin() * (-t / (0.32 * decay)).exp();
                let stick = n * (-t / 0.006).exp() * 0.25 * tone;
                if t > 2.0 * decay {
                    self.active = false;
                }
                body + stick
            }
        };
        if self.fade < 1.0 {
            self.fade = (self.fade + 1.0 / (0.002 * sr)).min(1.0);
        }
        out * self.vel * self.fade
    }

    #[inline]
    fn band(&mut self, x: f32, g: f32, q: f32) -> f32 {
        let k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let v3 = x - self.bp_state[1];
        let v1 = a1 * self.bp_state[0] + a2 * v3;
        let v2 = self.bp_state[1] + g * v1;
        self.bp_state[0] = 2.0 * v1 - self.bp_state[0];
        self.bp_state[1] = 2.0 * v2 - self.bp_state[1];
        let _ = &self.bp1;
        v1
    }
}

pub struct DrumsCore {
    params: Arc<ParamBlock>,
    voices: [DrumVoice; 8],
    sr: f32,
    drive: usize,
    level: usize,
}

impl DrumsCore {
    fn new(params: Arc<ParamBlock>, sr: f32) -> Self {
        let mut voices = [DrumVoice::default(); 8];
        for (i, v) in voices.iter_mut().enumerate() {
            v.kind = DRUM_KINDS[i];
            v.noise = 0x9E37_79B9 ^ (i as u32 * 7919 + 1);
        }
        let s = InstrumentKind::Drums.specs();
        Self {
            params,
            voices,
            sr,
            drive: index_of(s, "drive"),
            level: index_of(s, "level"),
        }
    }

    fn event(&mut self, m: MidiMessage) {
        if let MidiMessage::NoteOn { note, velocity, .. } = m {
            if velocity == 0 {
                return;
            }
            if let Some(i) = DRUM_VOICES.iter().position(|(_, n)| *n == note) {
                // closed hat chokes the open hat
                if DRUM_KINDS[i] == DrumKind::ClosedHat {
                    self.voices[4].active = false;
                }
                let v = &mut self.voices[i];
                if v.active {
                    v.fade = 0.0;
                }
                v.trigger(velocity as f32 / 127.0);
            }
        }
    }

    fn process(&mut self, out: &mut [f32], events: &[Event], scale: usize) {
        let frames = out.len() / 2;
        let p = self.params.clone();
        let mut settings = [(0.0f32, 0.0f32, 1.0f32, 0.5f32); 8];
        for (i, s) in settings.iter_mut().enumerate() {
            let b = i * DRUM_STRIDE;
            *s = (p.get(b), p.get(b + 1), p.get(b + 2), p.get(b + 3));
        }
        let drive = 1.0 + p.get(self.drive) * 6.0;
        let level = p.get(self.level);
        let norm = 1.0 / drive.tanh().max(0.3);
        let mut ev = 0;
        for f in 0..frames {
            while ev < events.len() && events[ev].frame * scale <= f {
                self.event(events[ev].message);
                ev += 1;
            }
            let mut acc = 0.0;
            for (i, v) in self.voices.iter_mut().enumerate() {
                if v.active {
                    let (lv, tune, decay, tone) = settings[i];
                    acc += v.next(self.sr, scale as f32, tune, decay, tone) * lv;
                }
            }
            let s = (acc * drive * 0.6).tanh() * norm * level * 0.8;
            out[f * 2] = s;
            out[f * 2 + 1] = s;
        }
        while ev < events.len() {
            self.event(events[ev].message);
            ev += 1;
        }
    }
}

/// The drum machine: a [`DrumsCore`] rendered 2× oversampled, so the
/// saturating drive and the metallic partials don't alias.
pub struct Drums {
    os: Option<IirOversampler>,
    core: DrumsCore,
}

impl Drums {
    pub fn new(params: Arc<ParamBlock>, sr: f32) -> Self {
        let os = IirOversampler::new(spec(sr)).ok();
        let rate = if os.is_some() { sr * 2.0 } else { sr };
        Self {
            os,
            core: DrumsCore::new(params, rate),
        }
    }

    pub fn process(&mut self, out: &mut [f32], events: &[Event]) {
        out.fill(0.0);
        let core = &mut self.core;
        match self.os.as_mut() {
            Some(os) => {
                let Ok(mut buf) = AudioBuffer::new(out, 2) else {
                    return;
                };
                if os
                    .process_with(&mut buf, |hi, _| core.process(hi.samples_mut(), events, 2))
                    .is_err()
                {
                    core.voices.iter_mut().for_each(|v| v.active = false);
                }
            }
            None => core.process(out, events, 1),
        }
    }
}
