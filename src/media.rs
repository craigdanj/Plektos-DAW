//! Audio files used by the project: decoded once, resampled to the engine
//! rate with Soniclaw's best windowed-sinc converter (about -130 dB THD+N on
//! a 9 kHz tone, 44.1 → 48 kHz), and summarised as peaks for drawing.

use crate::engine::AudioData;
use soniclaw::dsp::resample::ResampleQuality;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Frames summarised by one peak pair.
pub const PEAK_FRAMES: usize = 256;

pub struct Media {
    pub data: Arc<AudioData>,
    /// (min, max) of the mono sum per `PEAK_FRAMES` frames.
    pub peaks: Vec<[f32; 2]>,
    pub seconds: f64,
    pub original_rate: u32,
    pub channels: u16,
}

#[derive(Default)]
pub struct Pool {
    items: HashMap<String, Arc<Media>>,
    errors: HashMap<String, String>,
    /// Folder relative paths resolve against (the project's folder).
    pub base: Option<PathBuf>,
    pub sample_rate: u32,
}

impl Pool {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            ..Default::default()
        }
    }

    pub fn resolve(&self, path: &str) -> PathBuf {
        let p = Path::new(path);
        if p.is_absolute() {
            p.to_path_buf()
        } else if let Some(b) = &self.base {
            b.join(p)
        } else {
            p.to_path_buf()
        }
    }

    pub fn get(&self, path: &str) -> Option<&Arc<Media>> {
        self.items.get(path)
    }
    pub fn error(&self, path: &str) -> Option<&String> {
        self.errors.get(path)
    }

    /// Load (or return) `path`. Errors are remembered so a missing file is
    /// reported once rather than retried every frame.
    pub fn load(&mut self, path: &str) -> Result<Arc<Media>, String> {
        if let Some(m) = self.items.get(path) {
            return Ok(m.clone());
        }
        if let Some(e) = self.errors.get(path) {
            return Err(e.clone());
        }
        match decode(&self.resolve(path), self.sample_rate) {
            Ok(m) => {
                let m = Arc::new(m);
                self.items.insert(path.to_string(), m.clone());
                Ok(m)
            }
            Err(e) => {
                self.errors.insert(path.to_string(), e.clone());
                Err(e)
            }
        }
    }

    /// Add already-decoded engine-rate audio (a fresh recording).
    pub fn insert_recording(&mut self, path: &str, stereo: Vec<f32>) {
        let m = from_stereo(stereo, self.sample_rate, self.sample_rate, 2);
        self.errors.remove(path);
        self.items.insert(path.to_string(), Arc::new(m));
    }

    /// Make sure everything the project uses is loaded.
    pub fn load_all(&mut self, paths: &[String]) -> Vec<String> {
        paths
            .iter()
            .filter_map(|p| self.load(p).err().map(|e| format!("{p}: {e}")))
            .collect()
    }

    /// Change the engine rate: everything is decoded again.
    pub fn set_rate(&mut self, sample_rate: u32) {
        if sample_rate != self.sample_rate {
            self.sample_rate = sample_rate;
            self.items.clear();
            self.errors.clear();
        }
    }

    pub fn forget_errors(&mut self) {
        self.errors.clear();
    }
}

fn decode(path: &Path, rate: u32) -> Result<Media, String> {
    let file = soniclaw::io::read_wav(path).map_err(|e| e.to_string())?;
    if file.channels == 0 || file.samples.is_empty() {
        return Err("empty audio file".into());
    }
    let original = file.sample_rate;
    let channels = file.channels;
    let file = if file.sample_rate != rate {
        file.resampled(rate, ResampleQuality::SincBest)
            .map_err(|e| e.to_string())?
    } else {
        file
    };
    let ch = file.channels as usize;
    let frames = file.samples.len() / ch;
    let mut stereo = Vec::with_capacity(frames * 2);
    for f in file.samples.chunks_exact(ch) {
        let l = f[0];
        let r = if ch > 1 { f[1] } else { l };
        stereo.push(l);
        stereo.push(r);
    }
    Ok(from_stereo(stereo, rate, original, channels))
}

fn from_stereo(stereo: Vec<f32>, rate: u32, original_rate: u32, channels: u16) -> Media {
    let frames = stereo.len() / 2;
    let peaks = stereo
        .chunks(PEAK_FRAMES * 2)
        .map(|c| {
            let (mut lo, mut hi) = (0.0f32, 0.0f32);
            for f in c.chunks_exact(2) {
                let m = (f[0] + f[1]) * 0.5;
                lo = lo.min(m);
                hi = hi.max(m);
            }
            [lo.max(-1.0), hi.min(1.0)]
        })
        .collect();
    Media {
        data: Arc::new(AudioData {
            frames,
            samples: stereo,
        }),
        peaks,
        seconds: frames as f64 / rate.max(1) as f64,
        original_rate,
        channels,
    }
}
