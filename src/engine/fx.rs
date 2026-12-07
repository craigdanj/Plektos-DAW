//! Insert effects: Soniclaw `AutomatedEffect`s plus Cadence's 4-band EQ.

use super::shared::ParamBlock;
use crate::params::{FxKind, EQ_BANDS, EQ_STRIDE};
use soniclaw::core::{
    AudioBuffer, AudioProcessor, Error, Parameter, ProcessContext, ProcessSpec, Transport,
};
use soniclaw::dsp::AutomatedEffect;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The UI's handle on one insert's live settings. Survives chain rebuilds.
#[derive(Clone)]
pub enum FxParams {
    Soniclaw(Vec<Arc<Parameter>>),
    Block(Arc<ParamBlock>),
}

impl FxParams {
    pub fn set(&self, i: usize, v: f32) {
        match self {
            FxParams::Soniclaw(p) => {
                if let Some(p) = p.get(i) {
                    let info = p.info();
                    let _ = p.set(v.clamp(info.min, info.max));
                }
            }
            FxParams::Block(b) => b.set(i, v),
        }
    }
}

#[derive(Clone)]
pub struct FxHandle {
    pub kind: FxKind,
    pub enabled: Arc<AtomicBool>,
    pub params: FxParams,
}

pub enum FxProc {
    Soniclaw(Box<AutomatedEffect>),
    Eq(Box<Eq>),
    /// A CLAP/VST3 effect (built by the controller's plug-in host).
    Native(Box<dyn AudioProcessor>),
}

pub struct FxUnit {
    pub id: u64,
    pub enabled: Arc<AtomicBool>,
    pub proc: FxProc,
    /// Processing delay in frames, also while bypassed (the plug-in keeps running).
    pub latency: usize,
    bypass: Option<Box<Bypass>>,
}

pub type Chain = Vec<FxUnit>;

impl FxUnit {
    /// Build and prepare an insert (control thread). Reuses `handle` so the
    /// UI keeps talking to the same parameters across rebuilds.
    pub fn build(
        id: u64,
        kind: FxKind,
        values: &[f32],
        handle: Option<&FxHandle>,
        spec: ProcessSpec,
    ) -> Result<(FxUnit, FxHandle), Error> {
        let enabled = handle.map_or_else(|| Arc::new(AtomicBool::new(true)), |h| h.enabled.clone());
        match kind.soniclaw() {
            Some(sk) => {
                let mut fx = AutomatedEffect::new(sk, &format!("fx{id}"))?;
                match handle.map(|h| &h.params) {
                    Some(FxParams::Soniclaw(existing))
                        if existing.len() == fx.parameters().len() =>
                    {
                        fx.reuse_parameters(existing)?
                    }
                    _ => {
                        for (p, v) in fx.parameters().iter().zip(values) {
                            let info = p.info();
                            let _ = p.set(v.clamp(info.min, info.max));
                        }
                    }
                }
                fx.prepare(spec)?;
                let params = FxParams::Soniclaw(fx.parameters().to_vec());
                Ok((
                    FxUnit {
                        id,
                        enabled: enabled.clone(),
                        proc: FxProc::Soniclaw(Box::new(fx)),
                        latency: 0,
                        bypass: None,
                    },
                    FxHandle {
                        kind,
                        enabled,
                        params,
                    },
                ))
            }
            None => {
                let block = match handle.map(|h| &h.params) {
                    Some(FxParams::Block(b)) => b.clone(),
                    _ => Arc::new(ParamBlock::new(values)),
                };
                let eq = Eq::new(block.clone(), spec.sample_rate as f32);
                Ok((
                    FxUnit {
                        id,
                        enabled: enabled.clone(),
                        proc: FxProc::Eq(Box::new(eq)),
                        latency: 0,
                        bypass: None,
                    },
                    FxHandle {
                        kind,
                        enabled,
                        params: FxParams::Block(block),
                    },
                ))
            }
        }
    }

    /// Wrap a running plug-in processor as an insert.
    pub fn native(
        id: u64,
        proc: Box<dyn AudioProcessor>,
        latency: usize,
        handle: Option<&FxHandle>,
    ) -> (FxUnit, FxHandle) {
        let enabled = handle.map_or_else(|| Arc::new(AtomicBool::new(true)), |h| h.enabled.clone());
        (
            FxUnit {
                id,
                enabled: enabled.clone(),
                proc: FxProc::Native(proc),
                latency,
                bypass: (latency > 0).then(|| Box::new(Bypass::new(latency))),
            },
            FxHandle {
                kind: FxKind::Plugin,
                enabled,
                params: FxParams::Block(Arc::new(ParamBlock::new(&[]))),
            },
        )
    }

    pub fn process(&mut self, buf: &mut [f32], transport: Transport) {
        if !self.enabled.load(Ordering::Relaxed) {
            // a bypassed plug-in keeps running (its tail and state stay intact) and
            // its output is replaced by the input delayed by the plug-in's latency,
            // so switching it off doesn't shift the track in time
            if let (FxProc::Native(p), Some(b)) = (&mut self.proc, self.bypass.as_mut()) {
                let n = buf.len();
                b.wet[..n].copy_from_slice(buf);
                if let Ok(mut ab) = AudioBuffer::new(&mut b.wet[..n], 2) {
                    p.process(
                        &mut ab,
                        &ProcessContext {
                            events: &[],
                            transport,
                        },
                    );
                }
                b.delay(buf);
            }
            return;
        }
        if let Some(b) = self.bypass.as_mut() {
            b.push(buf);
        }
        match &mut self.proc {
            FxProc::Native(p) => {
                if let Ok(mut b) = AudioBuffer::new(buf, 2) {
                    p.process(
                        &mut b,
                        &ProcessContext {
                            events: &[],
                            transport,
                        },
                    );
                }
            }
            FxProc::Soniclaw(fx) => {
                if let Ok(mut b) = AudioBuffer::new(buf, 2) {
                    let ctx = ProcessContext {
                        events: &[],
                        transport: Transport::default(),
                    };
                    fx.process(&mut b, &ctx);
                }
            }
            FxProc::Eq(eq) => eq.process(buf),
        }
    }
}

/// Process a stereo interleaved buffer through a chain.
pub fn run_chain(chain: &mut Chain, buf: &mut [f32], transport: Transport) {
    for u in chain.iter_mut() {
        u.process(buf, transport);
    }
}

/// Total processing delay of a chain in frames.
pub fn chain_latency(chain: &Chain) -> usize {
    chain.iter().map(|u| u.latency).sum()
}

/// Dry signal delayed by a plug-in's latency, for bypass.
pub struct Bypass {
    line: Vec<f32>,
    pos: usize,
    wet: Vec<f32>,
}

impl Bypass {
    fn new(latency: usize) -> Self {
        Self {
            line: vec![0.0; latency * 2],
            pos: 0,
            wet: vec![0.0; super::MAX_BLOCK * 2],
        }
    }
    /// Record input while the plug-in is active.
    fn push(&mut self, buf: &[f32]) {
        for x in buf {
            self.line[self.pos] = *x;
            self.pos = (self.pos + 1) % self.line.len();
        }
    }
    /// Replace `buf` with itself delayed.
    fn delay(&mut self, buf: &mut [f32]) {
        for x in buf.iter_mut() {
            std::mem::swap(x, &mut self.line[self.pos]);
            self.pos = (self.pos + 1) % self.line.len();
        }
    }
}

// ---------------------------------------------------------------------------
// EQ
// ---------------------------------------------------------------------------

/// RBJ biquad coefficients `(b, a)` for shape index (see `params::EQ_SHAPES`).
pub fn biquad(shape: usize, freq: f32, gain_db: f32, q: f32, sr: f32) -> ([f32; 3], [f32; 3]) {
    let f0 = freq.clamp(10.0, sr * 0.49);
    let w0 = TAU * f0 / sr;
    let (cw, sw) = (w0.cos(), w0.sin());
    let q = q.max(0.05);
    let al = sw / (2.0 * q);
    let a = 10f32.powf(gain_db / 40.0);
    let sa = 2.0 * a.sqrt() * al;
    match shape {
        1 => (
            [
                a * ((a + 1.0) - (a - 1.0) * cw + sa),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cw),
                a * ((a + 1.0) - (a - 1.0) * cw - sa),
            ],
            [
                (a + 1.0) + (a - 1.0) * cw + sa,
                -2.0 * ((a - 1.0) + (a + 1.0) * cw),
                (a + 1.0) + (a - 1.0) * cw - sa,
            ],
        ),
        2 => (
            [
                a * ((a + 1.0) + (a - 1.0) * cw + sa),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cw),
                a * ((a + 1.0) + (a - 1.0) * cw - sa),
            ],
            [
                (a + 1.0) - (a - 1.0) * cw + sa,
                2.0 * ((a - 1.0) - (a + 1.0) * cw),
                (a + 1.0) - (a - 1.0) * cw - sa,
            ],
        ),
        3 => (
            [(1.0 + cw) / 2.0, -(1.0 + cw), (1.0 + cw) / 2.0],
            [1.0 + al, -2.0 * cw, 1.0 - al],
        ),
        4 => (
            [(1.0 - cw) / 2.0, 1.0 - cw, (1.0 - cw) / 2.0],
            [1.0 + al, -2.0 * cw, 1.0 - al],
        ),
        5 => ([1.0, -2.0 * cw, 1.0], [1.0 + al, -2.0 * cw, 1.0 - al]),
        _ => (
            [1.0 + al * a, -2.0 * cw, 1.0 - al * a],
            [1.0 + al / a, -2.0 * cw, 1.0 - al / a],
        ),
    }
}

#[derive(Clone, Copy, Default)]
struct Band {
    /// Normalised b0 b1 b2 a1 a2.
    c: [f32; 5],
    /// Target coefficients; `c` glides towards them to avoid zipper noise.
    target: [f32; 5],
    z: [[f32; 2]; 2],
    on: bool,
}

pub struct Eq {
    params: Arc<ParamBlock>,
    bands: [Band; EQ_BANDS],
    sr: f32,
    last: [f32; EQ_BANDS * EQ_STRIDE + 1],
    out_gain: f32,
}

impl Eq {
    pub fn new(params: Arc<ParamBlock>, sr: f32) -> Self {
        let mut eq = Self {
            params,
            bands: [Band::default(); EQ_BANDS],
            sr,
            last: [f32::NAN; EQ_BANDS * EQ_STRIDE + 1],
            out_gain: 1.0,
        };
        eq.update(true);
        eq
    }

    fn update(&mut self, snap: bool) {
        let n = EQ_BANDS * EQ_STRIDE + 1;
        let mut changed = false;
        for i in 0..n {
            let v = self.params.get(i);
            if v != self.last[i] {
                self.last[i] = v;
                changed = true;
            }
        }
        if !changed {
            return;
        }
        for (b, band) in self.bands.iter_mut().enumerate() {
            let o = b * EQ_STRIDE;
            let l = &self.last;
            band.on = l[o + 4] >= 0.5;
            let shape = l[o].round().clamp(0.0, 5.0) as usize;
            let (bb, aa) = biquad(shape, l[o + 1], l[o + 2], l[o + 3], self.sr);
            let a0 = aa[0];
            band.target = [bb[0] / a0, bb[1] / a0, bb[2] / a0, aa[1] / a0, aa[2] / a0];
            if snap || !band.on {
                band.c = band.target;
            }
        }
        self.out_gain = 10f32.powf(self.last[n - 1] / 20.0);
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        self.update(false);
        for band in self.bands.iter_mut() {
            if !band.on {
                band.z = [[0.0; 2]; 2];
                continue;
            }
            for frame in buf.chunks_exact_mut(2) {
                for k in 0..5 {
                    band.c[k] += (band.target[k] - band.c[k]) * 0.002;
                }
                let c = band.c;
                for (x, z) in frame.iter_mut().zip(band.z.iter_mut()) {
                    let y = c[0] * *x + z[0];
                    z[0] = c[1] * *x - c[3] * y + z[1];
                    z[1] = c[2] * *x - c[4] * y;
                    if !y.is_finite() {
                        *z = [0.0; 2];
                        *x = 0.0;
                    } else {
                        *x = y;
                    }
                }
            }
        }
        if (self.out_gain - 1.0).abs() > 1e-6 {
            for x in buf.iter_mut() {
                *x *= self.out_gain;
            }
        }
    }
}
