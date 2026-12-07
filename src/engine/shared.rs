//! Lock-free state shared between the UI thread and the audio thread.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

/// An `f32` stored in an `AtomicU32`.
#[derive(Debug, Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Relaxed)
    }
    /// Raise to `v` if larger (for peak meters; values are non-negative).
    pub fn max(&self, v: f32) {
        if v.is_finite() && v > 0.0 {
            self.0.fetch_max(v.to_bits(), Relaxed);
        }
    }
    /// Read and reset to zero.
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Relaxed))
    }
}

/// Live controls of one track, written by the UI every frame.
#[derive(Debug)]
pub struct TrackShared {
    /// Fader gain (linear).
    pub gain: AtomicF32,
    /// −1..=1
    pub pan: AtomicF32,
    pub sends: [AtomicF32; 2],
    /// False when muted, or when another track is soloed.
    pub audible: AtomicBool,
    /// Pass the audio input through this track.
    pub monitor: AtomicBool,
    /// Peak levels since the UI last read them.
    pub peak: [AtomicF32; 2],
}

impl Default for TrackShared {
    fn default() -> Self {
        Self {
            gain: AtomicF32::new(1.0),
            pan: AtomicF32::new(0.0),
            sends: [AtomicF32::new(0.0), AtomicF32::new(0.0)],
            audible: AtomicBool::new(true),
            monitor: AtomicBool::new(false),
            peak: [AtomicF32::new(0.0), AtomicF32::new(0.0)],
        }
    }
}

/// A return bus's level and meters.
#[derive(Debug)]
pub struct BusShared {
    pub gain: AtomicF32,
    pub peak: [AtomicF32; 2],
}

impl Default for BusShared {
    fn default() -> Self {
        Self {
            gain: AtomicF32::new(1.0),
            peak: [AtomicF32::new(0.0), AtomicF32::new(0.0)],
        }
    }
}

pub const NO_TRACK: u64 = u64::MAX;

/// Transport and global state.
#[derive(Debug)]
pub struct Shared {
    /// Reported by the engine.
    pub playing: AtomicBool,
    /// Song position in frames, reported by the engine.
    pub position: AtomicU64,
    pub loop_on: AtomicBool,
    pub loop_start: AtomicU64,
    pub loop_end: AtomicU64,
    pub metronome: AtomicBool,
    /// Record-enable (takes effect while playing).
    pub recording: AtomicBool,
    /// Track that receives live MIDI (selected or armed instrument track).
    pub live_track: AtomicU64,
    /// Track whose input is being recorded (armed audio track).
    pub record_audio_track: AtomicU64,
    /// The device delivers input samples (duplex mode).
    pub input_active: AtomicBool,
    pub input_peak: [AtomicF32; 2],
    /// Request a latency calibration (the engine clears it when done).
    pub calibrate: AtomicBool,
    /// Input trim (linear), applied before metering, monitoring and recording.
    pub input_gain: AtomicF32,
    /// Set when the raw input reaches full scale (converter clipping); the UI resets it.
    pub input_clip: AtomicBool,
    pub master_gain: AtomicF32,
    pub master: BusShared,
    pub returns: [BusShared; 2],
    /// Block processing time / block duration.
    pub cpu: AtomicF32,
    /// Input frames dropped because the UI did not drain the record queue in time.
    pub input_overruns: AtomicU64,
    /// Commands the engine has applied (old processors are in the garbage queue).
    pub applied: AtomicU64,
    /// The engine has been dropped.
    pub engine_gone: AtomicBool,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            playing: AtomicBool::new(false),
            position: AtomicU64::new(0),
            loop_on: AtomicBool::new(false),
            loop_start: AtomicU64::new(0),
            loop_end: AtomicU64::new(0),
            metronome: AtomicBool::new(false),
            recording: AtomicBool::new(false),
            live_track: AtomicU64::new(NO_TRACK),
            record_audio_track: AtomicU64::new(NO_TRACK),
            input_active: AtomicBool::new(false),
            input_peak: [AtomicF32::new(0.0), AtomicF32::new(0.0)],
            calibrate: AtomicBool::new(false),
            input_gain: AtomicF32::new(1.0),
            input_clip: AtomicBool::new(false),
            master_gain: AtomicF32::new(1.0),
            master: BusShared::default(),
            returns: [BusShared::default(), BusShared::default()],
            cpu: AtomicF32::new(0.0),
            input_overruns: AtomicU64::new(0),
            applied: AtomicU64::new(0),
            engine_gone: AtomicBool::new(false),
        }
    }
}

/// A block of atomically readable parameters (instrument and EQ settings).
#[derive(Debug, Default)]
pub struct ParamBlock(pub Vec<AtomicF32>);

impl ParamBlock {
    pub fn new(values: &[f32]) -> Self {
        Self(values.iter().map(|v| AtomicF32::new(*v)).collect())
    }
    pub fn get(&self, i: usize) -> f32 {
        self.0.get(i).map_or(0.0, |a| a.get())
    }
    pub fn set(&self, i: usize, v: f32) {
        if let Some(a) = self.0.get(i) {
            a.set(v)
        }
    }
}
