//! The real-time engine.
//!
//! The UI thread owns the [`Project`](crate::project::Project). Whenever its
//! structure changes it builds an immutable [`Song`] snapshot (note events and
//! audio-clip placements in frames) and sends it, together with freshly built
//! instruments and insert chains, through a lock-free command queue. The audio
//! thread swaps them in and hands the old ones back through a garbage queue so
//! nothing is freed on the audio thread. Live controls (faders, pans, sends,
//! instrument/FX knobs) are atomics written by the UI every frame.
//!
//! One [`Engine`] processor runs inside a Soniclaw `Engine` on a Soniclaw
//! output or duplex host.

pub mod control;
pub mod fx;
pub mod instruments;
pub mod latency;
pub mod shared;

use fx::{chain_latency, run_chain, Chain};
use instruments::Instrument;
use shared::{Shared, TrackShared, NO_TRACK};
use soniclaw::core::{
    AudioBuffer, AudioProcessor, Error, Event, MidiMessage, ProcessContext, ProcessSpec, Transport,
};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::Instant;

/// Largest block the engine renders in one go (bigger device blocks are split).
pub const MAX_BLOCK: usize = 256;
const MAX_EVENTS: usize = 1024;
/// Raw input at or above this is treated as converter clipping (−0.01 dBFS).
pub const CLIP_LEVEL: f32 = 0.999;

/// Decoded audio at the engine sample rate, stereo interleaved.
pub struct AudioData {
    pub frames: usize,
    pub samples: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeqEvent {
    /// Absolute song frame.
    pub frame: u64,
    pub key: u8,
    /// 0 = note off.
    pub velocity: u8,
}

pub struct AudioClipRt {
    pub start: u64,
    pub end: u64,
    /// Source frame at `start`.
    pub source: u64,
    pub data: Arc<AudioData>,
    pub gain: f32,
}

pub struct SongTrack {
    pub id: u64,
    pub shared: Arc<TrackShared>,
    pub events: Vec<SeqEvent>,
    pub audio: Vec<AudioClipRt>,
    /// Automation as (frame, normalised value), per `AutoTarget`.
    pub automation: [Vec<(u64, f32)>; 4],
}

/// Immutable arrangement snapshot.
pub struct Song {
    pub sample_rate: f64,
    pub frames_per_beat: f64,
    pub beats_per_bar: u32,
    pub tracks: Vec<SongTrack>,
}

impl Song {
    pub fn empty(sample_rate: f64) -> Self {
        Self {
            sample_rate,
            frames_per_beat: sample_rate * 0.5,
            beats_per_bar: 4,
            tracks: Vec::new(),
        }
    }
}

/// Per-track audio-thread state.
pub struct TrackProc {
    pub id: u64,
    pub instrument: Instrument,
    pub chain: Box<Chain>,
    events: Vec<Event>,
    held: [bool; 128],
    live_held: [bool; 128],
    flush: bool,
    buf: Vec<f32>,
    gain: f32,
    pan: f32,
    sends: [f32; 2],
    /// False until the first block: start at the target gain rather than ramping from unity.
    primed: bool,
    /// Feed delaying processors before the next played block (see `render`).
    preroll: bool,
}

impl TrackProc {
    pub fn new(id: u64, instrument: Instrument, chain: Chain) -> Self {
        Self {
            id,
            instrument,
            chain: Box::new(chain),
            events: Vec::with_capacity(MAX_EVENTS),
            held: [false; 128],
            live_held: [false; 128],
            flush: false,
            buf: vec![0.0; MAX_BLOCK * 2],
            gain: 1.0,
            pan: 0.0,
            sends: [0.0; 2],
            primed: false,
            preroll: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainTarget {
    Track(u64),
    Return(usize),
    Master,
}

pub enum Command {
    Song(Box<Song>),
    /// Add or replace a track's processor (instrument + chain).
    Track(Box<TrackProc>),
    Chain(ChainTarget, Box<Chain>),
    Play,
    Stop,
    Locate(u64),
    /// Silence every instrument.
    Panic,
}

/// Returned to the UI thread to be freed there.
pub enum Garbage {
    Song(Box<Song>),
    Track(Box<TrackProc>),
    Chain(Box<Chain>),
}

/// Sent to the UI while recording.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RecEvent {
    Note {
        frame: u64,
        key: u8,
        velocity: u8,
    },
    /// Audio input from this song frame on is in the input queue.
    AudioStart {
        frame: u64,
    },
    /// Latency calibration started: the input queue now carries the capture,
    /// beginning at the frame the first click was written.
    CalibrationStart,
    /// Calibration finished; the capture is complete.
    CalibrationEnd,
}

/// Queues connecting an [`Engine`] to its controller.
pub struct EngineQueues {
    pub commands: rtrb::Consumer<Command>,
    pub garbage: rtrb::Producer<Garbage>,
    pub record: rtrb::Producer<RecEvent>,
    pub input: rtrb::Producer<f32>,
    pub tap: rtrb::Producer<[f32; 2]>,
}

#[derive(Default)]
struct Click {
    t: f32,
    freq: f32,
    phase: f32,
    active: bool,
    pending: [(usize, bool); 8],
    n: usize,
}

pub struct Engine {
    shared: Arc<Shared>,
    q: EngineQueues,
    song: Box<Song>,
    // boxed so a removed track moves to the garbage queue without allocating
    #[allow(clippy::vec_box)]
    tracks: Vec<Box<TrackProc>>,
    returns: [Box<Chain>; 2],
    master: Box<Chain>,
    sr: f64,
    playing: bool,
    pos: u64,
    mix: Vec<f32>,
    sends: [Vec<f32>; 2],
    ret: Vec<f32>,
    input: Vec<f32>,
    live: Vec<Event>,
    last_live: u64,
    rec_audio: bool,
    rec_armed: bool,
    click: Click,
    /// Frames into a running latency calibration.
    cal: Option<usize>,
    cal_template: Vec<f32>,
    cal_spacing: usize,
    cal_length: usize,
    master_gain: f32,
    return_gain: [f32; 2],
}

impl Engine {
    pub fn new(shared: Arc<Shared>, q: EngineQueues, sample_rate: f64) -> Self {
        let mut tracks = Vec::with_capacity(512);
        tracks.clear();
        Self {
            shared,
            q,
            song: Box::new(Song::empty(sample_rate)),
            tracks,
            returns: [Box::default(), Box::default()],
            master: Box::default(),
            sr: sample_rate,
            playing: false,
            pos: 0,
            mix: vec![0.0; MAX_BLOCK * 2],
            sends: [vec![0.0; MAX_BLOCK * 2], vec![0.0; MAX_BLOCK * 2]],
            ret: vec![0.0; MAX_BLOCK * 2],
            input: vec![0.0; MAX_BLOCK * 2],
            live: Vec::with_capacity(MAX_EVENTS),
            last_live: NO_TRACK,
            rec_audio: false,
            rec_armed: false,
            click: Click::default(),
            cal: None,
            cal_template: latency::template(sample_rate),
            cal_spacing: latency::spacing(sample_rate),
            cal_length: latency::duration(sample_rate),
            master_gain: 1.0,
            return_gain: [1.0; 2],
        }
    }

    fn trash(&mut self, g: Garbage) {
        if let Err(rtrb::PushError::Full(g)) = self.q.garbage.push(g) {
            // never free on the audio thread; leak instead (only if the UI stalls)
            std::mem::forget(g);
        }
    }

    fn flush_all(&mut self) {
        for t in self.tracks.iter_mut() {
            t.flush = true;
        }
    }

    fn preroll_all(&mut self) {
        for t in self.tracks.iter_mut() {
            t.preroll = true;
        }
    }

    fn commands(&mut self) {
        let mut applied = 0;
        while let Ok(c) = self.q.commands.pop() {
            applied += 1;
            match c {
                Command::Song(s) => {
                    let old = std::mem::replace(&mut self.song, s);
                    self.trash(Garbage::Song(old));
                    // order processors like the song; drop removed tracks
                    let n = self.song.tracks.len();
                    let mut i = 0;
                    while i < n.min(self.tracks.len()) {
                        let id = self.song.tracks[i].id;
                        if self.tracks[i].id != id {
                            if let Some(j) =
                                (i + 1..self.tracks.len()).find(|j| self.tracks[*j].id == id)
                            {
                                self.tracks.swap(i, j);
                            }
                        }
                        i += 1;
                    }
                    let keep = (0..self.tracks.len().min(n))
                        .take_while(|i| self.tracks[*i].id == self.song.tracks[*i].id)
                        .count();
                    while self.tracks.len() > keep {
                        if let Some(t) = self.tracks.pop() {
                            self.trash(Garbage::Track(t));
                        }
                    }
                    // new snapshot may have moved notes under held keys
                    self.flush_all();
                }
                Command::Track(t) => {
                    if let Some(i) = self.tracks.iter().position(|x| x.id == t.id) {
                        let old = std::mem::replace(&mut self.tracks[i], t);
                        self.trash(Garbage::Track(old));
                    } else if self.tracks.len() < self.tracks.capacity() {
                        self.tracks.push(t);
                    } else {
                        self.trash(Garbage::Track(t));
                    }
                }
                Command::Chain(target, chain) => {
                    if let ChainTarget::Track(id) = target {
                        if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) {
                            t.preroll = true;
                        }
                    }
                    let slot = match target {
                        ChainTarget::Track(id) => self
                            .tracks
                            .iter_mut()
                            .find(|t| t.id == id)
                            .map(|t| &mut t.chain),
                        ChainTarget::Return(i) => self.returns.get_mut(i),
                        ChainTarget::Master => Some(&mut self.master),
                    };
                    match slot {
                        Some(s) => {
                            let old = std::mem::replace(s, chain);
                            self.trash(Garbage::Chain(old));
                        }
                        None => self.trash(Garbage::Chain(chain)),
                    }
                }
                Command::Play => {
                    if !self.playing {
                        self.playing = true;
                        self.flush_all();
                        self.preroll_all();
                    }
                }
                Command::Stop => {
                    self.playing = false;
                    self.flush_all();
                }
                Command::Locate(f) => {
                    self.pos = f;
                    self.flush_all();
                    self.preroll_all();
                }
                Command::Panic => {
                    for t in self.tracks.iter_mut() {
                        t.instrument.reset();
                        t.held = [false; 128];
                        t.live_held = [false; 128];
                    }
                }
            }
        }
        if applied > 0 {
            // processors replaced above are in the garbage queue by now
            self.shared
                .applied
                .fetch_add(applied, std::sync::atomic::Ordering::Release);
        }
    }

    /// Render one block of at most `MAX_BLOCK` frames into `out` (interleaved, `ch` channels).
    fn render(&mut self, out: &mut [f32], ch: usize, live_events: &[Event]) {
        let n = out.len() / ch;
        let sh = self.shared.clone();

        // ---- input
        let input_active = sh.input_active.load(Relaxed);
        let input = &mut self.input[..n * 2];
        if input_active {
            let trim = sh.input_gain.get();
            let (mut pl, mut pr) = (0.0f32, 0.0f32);
            let mut clipped = false;
            for (f, frame) in out.chunks_exact(ch).enumerate() {
                let l = frame[0];
                let r = if ch > 1 { frame[1] } else { l };
                // clipping is judged on the converter's output, before the trim
                clipped |= l.abs() >= CLIP_LEVEL || r.abs() >= CLIP_LEVEL;
                let (l, r) = (l * trim, r * trim);
                input[f * 2] = l;
                input[f * 2 + 1] = r;
                pl = pl.max(l.abs());
                pr = pr.max(r.abs());
            }
            sh.input_peak[0].max(pl);
            sh.input_peak[1].max(pr);
            if clipped {
                sh.input_clip.store(true, Relaxed);
            }
        } else {
            input.fill(0.0);
        }

        // ---- transport segments: (buffer offset, song frame, length)
        let fpb = self.song.frames_per_beat.max(1.0);
        let (loop_on, ls, le) = (
            sh.loop_on.load(Relaxed),
            sh.loop_start.load(Relaxed),
            sh.loop_end.load(Relaxed),
        );
        // a block that starts exactly on the loop end belongs to the loop start
        if self.playing && loop_on && le > ls && self.pos == le {
            self.pos = ls;
        }
        let start = self.pos;
        let mut segs = [(0usize, start, n), (0, 0, 0)];
        let mut nseg = 1;
        let mut next = start + n as u64;
        if self.playing && loop_on && le > ls && start < le && start + n as u64 > le {
            let first = (le - start) as usize;
            segs[0] = (0, start, first);
            segs[1] = (first, ls, n - first);
            nseg = 2;
            next = ls + (n - first) as u64;
        }
        let map = |f: usize| -> u64 {
            if nseg == 2 && f >= segs[1].0 {
                segs[1].1 + (f - segs[1].0) as u64
            } else {
                start + f as u64
            }
        };

        // ---- recording state
        let recording = self.playing && sh.recording.load(Relaxed);
        let rec_audio_track = sh.record_audio_track.load(Relaxed);
        let want_audio = recording && input_active && rec_audio_track != NO_TRACK;
        if want_audio && !self.rec_audio {
            let _ = self.q.record.push(RecEvent::AudioStart { frame: start });
        }
        self.rec_audio = want_audio;
        if want_audio {
            let slots = self.q.input.slots();
            if slots >= n * 2 {
                for s in &self.input[..n * 2] {
                    let _ = self.q.input.push(*s);
                }
            } else {
                sh.input_overruns.fetch_add(n as u64, Relaxed);
            }
        }
        self.rec_armed = recording;

        // ---- latency calibration (stopped transport, input device open)
        if self.cal.is_none() && sh.calibrate.load(Relaxed) {
            if input_active && !self.playing {
                self.cal = Some(0);
                let _ = self.q.record.push(RecEvent::CalibrationStart);
            } else {
                sh.calibrate.store(false, Relaxed);
                let _ = self.q.record.push(RecEvent::CalibrationEnd);
            }
        }
        let cal_start = self.cal;
        if cal_start.is_some() {
            if self.q.input.slots() >= n * 2 {
                for s in &self.input[..n * 2] {
                    let _ = self.q.input.push(*s);
                }
            } else {
                sh.input_overruns.fetch_add(n as u64, Relaxed);
            }
        }

        // ---- live MIDI routing
        let live_id = sh.live_track.load(Relaxed);
        if live_id != self.last_live {
            // release notes held on the previous live track
            if let Some(t) = self.tracks.iter_mut().find(|t| t.id == self.last_live) {
                t.flush = true;
            }
            self.last_live = live_id;
        }
        self.live.clear();
        for e in live_events.iter().take(MAX_EVENTS / 2) {
            self.live.push(*e);
        }

        let mix = &mut self.mix[..n * 2];
        mix.fill(0.0);
        for s in self.sends.iter_mut() {
            s[..n * 2].fill(0.0);
        }

        // ---- tracks
        let playing = self.playing;
        let pos_for_auto = segs[0].1;
        let loop_active = playing && loop_on && le > ls && start < le;
        let tempo = 60.0 * self.sr / fpb;
        let transport = Transport {
            sample_position: start,
            tempo,
            playing,
        };
        for (ti, st) in self.song.tracks.iter().enumerate() {
            let Some(tp) = self.tracks.get_mut(ti).filter(|t| t.id == st.id) else {
                continue;
            };
            // Plug-in delay compensation: a track whose instrument and inserts delay
            // the signal by `lat` frames reads its notes and clips `lat` frames early,
            // so its output lines up with the other tracks.
            let lat = (tp.instrument.latency() + chain_latency(&tp.chain)) as u64;
            let lp = (loop_active, ls, le);
            let (tsegs, tn) = if lat == 0 || !playing {
                let mut t = [(0usize, 0u64, 0usize); 4];
                t[..nseg].copy_from_slice(&segs[..nseg]);
                (t, nseg)
            } else {
                track_segs(start + lat, n, lp)
            };
            let segs = &tsegs[..tn];
            let ttransport = Transport {
                sample_position: segs[0].1,
                ..transport
            };
            tp.events.clear();
            if tp.flush {
                tp.flush = false;
                for k in 0..128u8 {
                    if tp.held[k as usize] {
                        tp.held[k as usize] = false;
                        tp.events.push(Event {
                            frame: 0,
                            message: MidiMessage::NoteOff {
                                channel: 0,
                                note: k,
                                velocity: 0,
                            },
                        });
                    }
                    if tp.live_held[k as usize] && st.id != live_id {
                        tp.live_held[k as usize] = false;
                        tp.events.push(Event {
                            frame: 0,
                            message: MidiMessage::NoteOff {
                                channel: 0,
                                note: k,
                                velocity: 0,
                            },
                        });
                    }
                }
            }
            if playing && tp.preroll {
                tp.preroll = false;
                // Just started (or the chain changed): the delaying processors are
                // empty. Feed them the `lat` frames they would have had before now,
                // so the first notes after Play aren't skipped by the read-ahead.
                let total = (lat as usize).min(MAX_PREROLL);
                let mut done = 0;
                while done < total {
                    let m = (total - done).min(MAX_BLOCK);
                    let (psegs, pn) = track_segs(start + done as u64, m, lp);
                    let psegs = &psegs[..pn];
                    sequence(&mut tp.events, &mut tp.held, st, psegs);
                    sort_events(&mut tp.events);
                    let buf = &mut tp.buf[..m * 2];
                    let t = Transport {
                        sample_position: psegs[0].1,
                        ..transport
                    };
                    tp.instrument.process(buf, &tp.events, t);
                    mix_clips(buf, st, psegs);
                    run_chain(&mut tp.chain, buf, t);
                    tp.events.clear();
                    done += m;
                }
            }
            if st.id == live_id {
                for e in &self.live {
                    match e.message {
                        MidiMessage::NoteOn { note, velocity, .. } if velocity > 0 => {
                            tp.live_held[note as usize & 127] = true;
                            if recording {
                                let _ = self.q.record.push(RecEvent::Note {
                                    frame: map(e.frame.min(n - 1)),
                                    key: note,
                                    velocity,
                                });
                            }
                        }
                        MidiMessage::NoteOn { note, .. } | MidiMessage::NoteOff { note, .. } => {
                            tp.live_held[note as usize & 127] = false;
                            if recording {
                                let _ = self.q.record.push(RecEvent::Note {
                                    frame: map(e.frame.min(n - 1)),
                                    key: note,
                                    velocity: 0,
                                });
                            }
                        }
                        _ => {}
                    }
                    if tp.events.len() < MAX_EVENTS {
                        tp.events.push(Event {
                            frame: e.frame.min(n - 1),
                            message: e.message,
                        });
                    }
                }
            }
            if playing {
                sequence(&mut tp.events, &mut tp.held, st, segs);
            }
            // stable sort by frame (live events were pushed first)
            sort_events(&mut tp.events);

            let buf = &mut tp.buf[..n * 2];
            tp.instrument.process(buf, &tp.events, ttransport);
            if playing {
                mix_clips(buf, st, segs);
            }
            if st.shared.monitor.load(Relaxed) && input_active {
                for (b, i) in buf.iter_mut().zip(&self.input[..n * 2]) {
                    *b += *i;
                }
            }
            run_chain(&mut tp.chain, buf, ttransport);

            // fader / pan / sends, automation overrides the static setting
            let auto = |t: usize, def: f32| {
                let pts = &st.automation[t];
                if pts.is_empty() {
                    return def;
                }
                let f = pos_for_auto;
                let i = pts.partition_point(|p| p.0 <= f);
                if i == 0 {
                    pts[0].1
                } else if i >= pts.len() {
                    pts[pts.len() - 1].1
                } else {
                    let (a, b) = (pts[i - 1], pts[i]);
                    let t = if b.0 > a.0 {
                        (f - a.0) as f32 / (b.0 - a.0) as f32
                    } else {
                        1.0
                    };
                    a.1 + (b.1 - a.1) * t
                }
            };
            let mut gain = st.shared.gain.get();
            if !st.automation[0].is_empty() {
                gain = db_to_gain(crate::project::norm_to_volume(auto(0, 0.0)));
            }
            if !st.shared.audible.load(Relaxed) {
                gain = 0.0;
            }
            let pan = if st.automation[1].is_empty() {
                st.shared.pan.get()
            } else {
                auto(1, 0.5) * 2.0 - 1.0
            };
            let sends = [
                if st.automation[2].is_empty() {
                    st.shared.sends[0].get()
                } else {
                    auto(2, 0.0)
                },
                if st.automation[3].is_empty() {
                    st.shared.sends[1].get()
                } else {
                    auto(3, 0.0)
                },
            ];
            if !tp.primed {
                tp.primed = true;
                tp.gain = gain;
                tp.pan = pan;
                tp.sends = sends;
            }
            let (g0, p0, s0) = (tp.gain, tp.pan, tp.sends);
            let inv = 1.0 / n.max(1) as f32;
            let (mut pl, mut pr) = (0.0f32, 0.0f32);
            for f in 0..n {
                let t = (f + 1) as f32 * inv;
                let g = g0 + (gain - g0) * t;
                let p = p0 + (pan - p0) * t;
                let (lg, rg) = ((1.0 - p).min(1.0) * g, (1.0 + p).min(1.0) * g);
                let l = buf[f * 2] * lg;
                let r = buf[f * 2 + 1] * rg;
                let l = if l.is_finite() { l } else { 0.0 };
                let r = if r.is_finite() { r } else { 0.0 };
                pl = pl.max(l.abs());
                pr = pr.max(r.abs());
                mix[f * 2] += l;
                mix[f * 2 + 1] += r;
                for (k, sb) in self.sends.iter_mut().enumerate() {
                    let s = s0[k] + (sends[k] - s0[k]) * t;
                    if s > 0.0 {
                        sb[f * 2] += l * s;
                        sb[f * 2 + 1] += r * s;
                    }
                }
            }
            tp.gain = gain;
            tp.pan = pan;
            tp.sends = sends;
            st.shared.peak[0].max(pl);
            st.shared.peak[1].max(pr);
        }

        // ---- returns
        for r in 0..2 {
            let buf = &mut self.ret[..n * 2];
            buf.copy_from_slice(&self.sends[r][..n * 2]);
            run_chain(&mut self.returns[r], buf, transport);
            let target = sh.returns[r].gain.get();
            let g0 = self.return_gain[r];
            let (mut pl, mut pr) = (0.0f32, 0.0f32);
            for f in 0..n {
                let g = g0 + (target - g0) * (f + 1) as f32 / n as f32;
                let (l, r2) = (buf[f * 2] * g, buf[f * 2 + 1] * g);
                let (l, r2) = (
                    if l.is_finite() { l } else { 0.0 },
                    if r2.is_finite() { r2 } else { 0.0 },
                );
                pl = pl.max(l.abs());
                pr = pr.max(r2.abs());
                mix[f * 2] += l;
                mix[f * 2 + 1] += r2;
            }
            self.return_gain[r] = target;
            sh.returns[r].peak[0].max(pl);
            sh.returns[r].peak[1].max(pr);
        }

        // ---- master
        run_chain(&mut self.master, mix, transport);
        let target = sh.master_gain.get();
        let g0 = self.master_gain;
        self.master_gain = target;

        // metronome clicks at beat boundaries
        self.click.n = 0;
        if playing && sh.metronome.load(Relaxed) {
            let bpb = self.song.beats_per_bar.max(1) as u64;
            for (off, from, len) in segs.iter().take(nseg) {
                let to = from + *len as u64;
                let mut beat = (*from as f64 / fpb).ceil() as u64;
                loop {
                    let bf = (beat as f64 * fpb).round() as u64;
                    if bf >= to || self.click.n >= self.click.pending.len() {
                        break;
                    }
                    if bf >= *from {
                        self.click.pending[self.click.n] =
                            (off + (bf - from) as usize, beat.is_multiple_of(bpb));
                        self.click.n += 1;
                    }
                    beat += 1;
                }
            }
        }
        let sr = self.sr as f32;
        let (mut pl, mut pr) = (0.0f32, 0.0f32);
        let mut pi = 0;
        for f in 0..n {
            let g = g0 + (target - g0) * (f + 1) as f32 / n as f32;
            let mut l = mix[f * 2] * g;
            let mut r = mix[f * 2 + 1] * g;
            while pi < self.click.n && self.click.pending[pi].0 <= f {
                let c = &mut self.click;
                c.active = true;
                c.t = 0.0;
                c.phase = 0.0;
                c.freq = if c.pending[pi].1 { 1760.0 } else { 1175.0 };
                pi += 1;
            }
            if self.click.active {
                let c = &mut self.click;
                c.phase = (c.phase + c.freq / sr).fract();
                let s = (c.phase * std::f32::consts::TAU).sin() * (-c.t / 0.012).exp() * 0.35;
                c.t += 1.0 / sr;
                if c.t > 0.08 {
                    c.active = false;
                }
                l += s;
                r += s;
            }
            if let Some(c0) = cal_start {
                let local = c0 + f;
                let (k, pos) = (
                    local / self.cal_spacing.max(1),
                    local % self.cal_spacing.max(1),
                );
                if k < latency::CLICKS && pos < self.cal_template.len() {
                    l += self.cal_template[pos];
                    r += self.cal_template[pos];
                }
            }
            let l = if l.is_finite() {
                l.clamp(-2.0, 2.0)
            } else {
                0.0
            };
            let r = if r.is_finite() {
                r.clamp(-2.0, 2.0)
            } else {
                0.0
            };
            pl = pl.max(l.abs());
            pr = pr.max(r.abs());
            let o = &mut out[f * ch..(f + 1) * ch];
            o[0] = l;
            if ch > 1 {
                o[1] = r;
                for x in o.iter_mut().skip(2) {
                    *x = 0.0;
                }
            }
            let _ = self.q.tap.push([l, r]);
        }
        sh.master.peak[0].max(pl);
        sh.master.peak[1].max(pr);

        if let Some(c) = self.cal {
            let c = c + n;
            if c >= self.cal_length {
                self.cal = None;
                sh.calibrate.store(false, Relaxed);
                let _ = self.q.record.push(RecEvent::CalibrationEnd);
            } else {
                self.cal = Some(c);
            }
        }
        if self.playing {
            self.pos = next;
        }
        sh.position.store(self.pos, Relaxed);
        sh.playing.store(self.playing, Relaxed);
    }
}

pub fn db_to_gain(db: f32) -> f32 {
    if db <= -59.9 {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

/// Longest plug-in latency compensated by pre-rolling (frames).
const MAX_PREROLL: usize = 16_384;

type Segments = ([(usize, u64, usize); 4], usize);

/// Song ranges for `n` frames read from song frame `pos`, wrapping at the loop
/// end when `lp = (active, start, end)` says the loop is running:
/// `(buffer offset, song frame, length)`.
fn track_segs(mut pos: u64, n: usize, lp: (bool, u64, u64)) -> Segments {
    let (active, ls, le) = lp;
    if active && pos >= le {
        pos = ls + (pos - ls) % (le - ls);
    }
    let mut t = [(0usize, 0u64, 0usize); 4];
    let (mut tn, mut off) = (0, 0);
    while off < n {
        let rest = n - off;
        let len = if active && pos < le && tn < 3 {
            rest.min((le - pos) as usize)
        } else {
            rest
        };
        t[tn] = (off, pos, len);
        tn += 1;
        off += len;
        pos += len as u64;
        if active && pos >= le {
            pos = ls;
        }
    }
    (t, tn)
}

/// Queue the song's notes for `segs`. Notes still held when a segment
/// wraps to the loop start are released there.
fn sequence(
    events: &mut Vec<Event>,
    held: &mut [bool; 128],
    st: &SongTrack,
    segs: &[(usize, u64, usize)],
) {
    for (si, (off, from, len)) in segs.iter().enumerate() {
        if si >= 1 {
            for k in 0..128u8 {
                if held[k as usize] && events.len() < MAX_EVENTS {
                    held[k as usize] = false;
                    events.push(Event {
                        frame: *off,
                        message: MidiMessage::NoteOff {
                            channel: 0,
                            note: k,
                            velocity: 0,
                        },
                    });
                }
            }
        }
        let to = from + *len as u64;
        let i0 = st.events.partition_point(|e| e.frame < *from);
        for e in st.events[i0..].iter().take_while(|e| e.frame < to) {
            if events.len() >= MAX_EVENTS {
                break;
            }
            let frame = off + (e.frame - from) as usize;
            let k = e.key as usize & 127;
            if e.velocity > 0 {
                held[k] = true;
                events.push(Event {
                    frame,
                    message: MidiMessage::NoteOn {
                        channel: 0,
                        note: e.key,
                        velocity: e.velocity,
                    },
                });
            } else if held[k] {
                held[k] = false;
                events.push(Event {
                    frame,
                    message: MidiMessage::NoteOff {
                        channel: 0,
                        note: e.key,
                        velocity: 0,
                    },
                });
            }
        }
    }
}

/// Stable insertion sort by frame (few events, no allocation).
fn sort_events(ev: &mut [Event]) {
    for i in 1..ev.len() {
        let mut j = i;
        while j > 0 && ev[j - 1].frame > ev[j].frame {
            ev.swap(j - 1, j);
            j -= 1;
        }
    }
}

/// Add the track's audio clips for `segs` into `buf`.
fn mix_clips(buf: &mut [f32], st: &SongTrack, segs: &[(usize, u64, usize)]) {
    for (off, from, len) in segs.iter() {
        let to = from + *len as u64;
        for c in st.audio.iter().filter(|c| c.start < to && c.end > *from) {
            let a = (*from).max(c.start);
            let b = to.min(c.end);
            let data = &c.data.samples;
            for f in a..b {
                let src = (c.source + (f - c.start)) as usize;
                if src >= c.data.frames {
                    break;
                }
                // 64-frame fades at clip edges
                let edge = ((f - c.start).min(c.end - 1 - f) as f32 / 64.0).min(1.0);
                let g = c.gain * edge;
                let o = (off + (f - from) as usize) * 2;
                buf[o] += data[src * 2] * g;
                buf[o + 1] += data[src * 2 + 1] * g;
            }
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // plug-in owners on the UI thread may now be unloaded
        self.shared
            .engine_gone
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

impl AudioProcessor for Engine {
    fn prepare(&mut self, spec: ProcessSpec) -> Result<(), Error> {
        if spec.channels == 0 {
            return Err(Error::InvalidParameter);
        }
        self.sr = spec.sample_rate;
        Ok(())
    }

    fn reset(&mut self) {}

    fn process(&mut self, buffer: &mut AudioBuffer<'_>, context: &ProcessContext<'_>) {
        let t0 = Instant::now();
        self.commands();
        let ch = buffer.channels();
        let frames = buffer.frames();
        let data = buffer.samples_mut();
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(MAX_BLOCK);
            // live events for this slice, re-based
            let mut tmp = [Event {
                frame: 0,
                message: MidiMessage::AllNotesOff,
            }; 64];
            let mut k = 0;
            for e in context
                .events
                .iter()
                .filter(|e| e.frame >= done && e.frame < done + n)
            {
                if k < tmp.len() {
                    tmp[k] = Event {
                        frame: e.frame - done,
                        message: e.message,
                    };
                    k += 1;
                }
            }
            self.render(&mut data[done * ch..(done + n) * ch], ch, &tmp[..k]);
            done += n;
        }
        let dur = frames as f64 / self.sr;
        if dur > 0.0 {
            let load = (t0.elapsed().as_secs_f64() / dur) as f32;
            let prev = self.shared.cpu.get();
            self.shared.cpu.set(prev + (load - prev) * 0.1);
        }
    }
}
