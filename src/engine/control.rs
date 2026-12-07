//! The UI thread's side of the engine: builds snapshots, instruments and
//! insert chains when the project's structure changes, and mirrors live
//! controls into atomics every frame.

use super::fx::{Chain, FxHandle, FxUnit};
use super::instruments::Instrument;
use super::shared::{ParamBlock, Shared, TrackShared, NO_TRACK};
use super::*;
use crate::media::Pool;
use crate::params::{InstrumentKind, ParamSpec};
use crate::project::{AutoTarget, ClipData, Insert, Project, TrackKind};
use soniclaw::dsp::Sample;
use std::collections::HashMap;
use std::sync::atomic::Ordering::Relaxed;

struct TrackHandles {
    shared: Arc<TrackShared>,
    kind: InstrumentKind,
    params: Arc<ParamBlock>,
    /// (sample path, root note) the sampler was built with.
    sample: Option<(String, u8)>,
    sample_loaded: bool,
    chain: Vec<(u64, crate::params::FxKind)>,
}

pub struct Controller {
    pub shared: Arc<Shared>,
    commands: rtrb::Producer<Command>,
    garbage: rtrb::Consumer<Garbage>,
    pub record: rtrb::Consumer<RecEvent>,
    pub input: rtrb::Consumer<f32>,
    pub tap: rtrb::Consumer<[f32; 2]>,
    pub sample_rate: f64,
    tracks: HashMap<u64, TrackHandles>,
    fx: HashMap<u64, FxHandle>,
    return_chains: [Vec<(u64, crate::params::FxKind)>; 2],
    master_chain: Vec<(u64, crate::params::FxKind)>,
    built: bool,
    last_structure: u64,
    last_track_ids: Vec<u64>,
    /// Messages for the status bar (e.g. a sample that failed to load).
    pub notes: Vec<String>,
}

/// Queue sizes.
const COMMANDS: usize = 1024;
const GARBAGE: usize = 1024;

impl Controller {
    /// A connected controller/engine pair. Start the engine on a device (or
    /// a preview thread), then call [`Controller::sync`] every UI frame.
    pub fn new(sample_rate: f64) -> (Controller, Engine) {
        let shared = Arc::new(Shared::default());
        let (ctx, crx) = rtrb::RingBuffer::new(COMMANDS);
        let (gtx, grx) = rtrb::RingBuffer::new(GARBAGE);
        let (rtx, rrx) = rtrb::RingBuffer::new(8192);
        let (itx, irx) = rtrb::RingBuffer::new((sample_rate as usize * 2 * 4).max(65_536));
        let (ttx, trx) = rtrb::RingBuffer::new(32_768);
        let engine = Engine::new(
            shared.clone(),
            EngineQueues {
                commands: crx,
                garbage: gtx,
                record: rtx,
                input: itx,
                tap: ttx,
            },
            sample_rate,
        );
        let c = Controller {
            shared,
            commands: ctx,
            garbage: grx,
            record: rrx,
            input: irx,
            tap: trx,
            sample_rate,
            tracks: HashMap::new(),
            fx: HashMap::new(),
            return_chains: [Vec::new(), Vec::new()],
            master_chain: Vec::new(),
            built: false,
            last_structure: 0,
            last_track_ids: Vec::new(),
            notes: Vec::new(),
        };
        (c, engine)
    }

    fn spec(&self) -> ProcessSpec {
        ProcessSpec {
            sample_rate: self.sample_rate,
            max_block_frames: MAX_BLOCK,
            channels: 2,
        }
    }

    fn send(&mut self, c: Command) {
        // the queue is large; if the engine is stalled, drop rather than block the UI
        let _ = self.commands.push(c);
    }

    pub fn play(&mut self) {
        self.send(Command::Play);
    }
    pub fn stop(&mut self) {
        self.send(Command::Stop);
    }
    pub fn locate(&mut self, frame: u64) {
        self.shared.position.store(frame, Relaxed);
        self.send(Command::Locate(frame));
    }
    pub fn panic(&mut self) {
        self.send(Command::Panic);
    }
    pub fn position(&self) -> u64 {
        self.shared.position.load(Relaxed)
    }
    pub fn playing(&self) -> bool {
        self.shared.playing.load(Relaxed)
    }

    /// Insert parameter handle, for knobs that want to read live values.
    pub fn fx_handle(&self, id: u64) -> Option<&FxHandle> {
        self.fx.get(&id)
    }

    fn build_chain(&mut self, inserts: &[Insert]) -> Chain {
        let spec = self.spec();
        let mut chain = Vec::with_capacity(inserts.len());
        for ins in inserts {
            match FxUnit::build(ins.id, ins.kind, &ins.params, self.fx.get(&ins.id), spec) {
                Ok((unit, handle)) => {
                    self.fx.insert(ins.id, handle);
                    chain.push(unit);
                }
                Err(e) => self.notes.push(format!("{}: {e:?}", ins.kind.name())),
            }
        }
        chain
    }

    /// Bring the engine up to date with `project`. Cheap when nothing changed.
    pub fn sync(&mut self, project: &Project, pool: &mut Pool) {
        while let Ok(g) = self.garbage.pop() {
            drop(g);
        }
        let sr = self.sample_rate as f32;

        // ---- per-track processors
        let ids: Vec<u64> = project.tracks.iter().map(|t| t.id).collect();
        for t in &project.tracks {
            let want_sample = if t.instrument.kind == InstrumentKind::Sampler {
                t.instrument.sample.clone().map(|s| {
                    (
                        s,
                        t.instrument
                            .params
                            .first()
                            .copied()
                            .unwrap_or(60.0)
                            .round()
                            .clamp(0.0, 127.0) as u8,
                    )
                })
            } else {
                None
            };
            let chain_sig: Vec<_> = t.inserts.iter().map(|i| (i.id, i.kind)).collect();
            let existing = self.tracks.get(&t.id);
            // a sampler whose file was missing is rebuilt once the file shows up (e.g. after recording)
            let late_sample = want_sample.as_ref().is_some_and(|(p, _)| {
                existing.is_some_and(|h| !h.sample_loaded) && pool.get(p).is_some()
            });
            let rebuild = existing
                .is_none_or(|h| h.kind != t.instrument.kind || h.sample != want_sample)
                || late_sample;
            if rebuild {
                let params = match existing {
                    Some(h) if h.kind == t.instrument.kind => h.params.clone(),
                    _ => Arc::new(ParamBlock::new(&t.instrument.params)),
                };
                let shared =
                    existing.map_or_else(|| Arc::new(TrackShared::default()), |h| h.shared.clone());
                let mut loaded = false;
                let sample = match &want_sample {
                    Some((path, root)) => match pool.load(path) {
                        Ok(m) => {
                            loaded = true;
                            Sample::new(m.data.samples.clone(), 2, self.sample_rate, *root).ok()
                        }
                        Err(e) => {
                            self.notes.push(format!("Sampler: {e}"));
                            None
                        }
                    },
                    None => None,
                };
                let instrument = Instrument::build(t.instrument.kind, params.clone(), sample, sr);
                let chain = self.build_chain(&t.inserts);
                self.send(Command::Track(Box::new(TrackProc::new(
                    t.id, instrument, chain,
                ))));
                self.tracks.insert(
                    t.id,
                    TrackHandles {
                        shared,
                        kind: t.instrument.kind,
                        params,
                        sample: want_sample,
                        sample_loaded: loaded,
                        chain: chain_sig,
                    },
                );
            } else if existing.is_some_and(|h| h.chain != chain_sig) {
                let chain = self.build_chain(&t.inserts);
                self.send(Command::Chain(ChainTarget::Track(t.id), Box::new(chain)));
                if let Some(h) = self.tracks.get_mut(&t.id) {
                    h.chain = chain_sig;
                }
            }
        }
        self.tracks.retain(|id, _| ids.contains(id));

        // ---- returns and master
        for (r, bus) in project.returns.iter().enumerate().take(2) {
            let sig: Vec<_> = bus.fx.iter().map(|i| (i.id, i.kind)).collect();
            if !self.built || self.return_chains[r] != sig {
                let chain = self.build_chain(&bus.fx);
                self.send(Command::Chain(ChainTarget::Return(r), Box::new(chain)));
                self.return_chains[r] = sig;
            }
        }
        let sig: Vec<_> = project
            .master
            .inserts
            .iter()
            .map(|i| (i.id, i.kind))
            .collect();
        if !self.built || self.master_chain != sig {
            let chain = self.build_chain(&project.master.inserts);
            self.send(Command::Chain(ChainTarget::Master, Box::new(chain)));
            self.master_chain = sig;
        }
        let live_fx: Vec<u64> = project
            .tracks
            .iter()
            .flat_map(|t| t.inserts.iter())
            .chain(project.returns.iter().flat_map(|r| r.fx.iter()))
            .chain(project.master.inserts.iter())
            .map(|i| i.id)
            .collect();
        self.fx.retain(|id, _| live_fx.contains(id));

        // ---- song snapshot
        let structure = project.structure_hash() ^ (pool.sample_rate as u64).rotate_left(17);
        if !self.built || structure != self.last_structure || ids != self.last_track_ids {
            let song = self.build_song(project, pool);
            self.send(Command::Song(Box::new(song)));
            self.last_structure = structure;
            self.last_track_ids = ids;
        }
        self.built = true;

        // ---- live controls
        let any_solo = project.tracks.iter().any(|t| t.solo);
        for t in &project.tracks {
            if let Some(h) = self.tracks.get(&t.id) {
                h.shared.gain.set(db_to_gain(t.volume_db));
                h.shared.pan.set(t.pan.clamp(-1.0, 1.0));
                h.shared.sends[0].set(t.sends[0]);
                h.shared.sends[1].set(t.sends[1]);
                h.shared
                    .audible
                    .store(!t.mute && (!any_solo || t.solo), Relaxed);
                h.shared
                    .monitor
                    .store(t.kind == TrackKind::Audio && t.arm && t.monitor, Relaxed);
                let specs: &[ParamSpec] = t.instrument.kind.specs();
                for (i, v) in t.instrument.params.iter().enumerate() {
                    let v = specs.get(i).map_or(*v, |s| s.clamp(*v));
                    h.params.set(i, v);
                }
            }
            self.write_inserts(&t.inserts);
        }
        for (r, bus) in project.returns.iter().enumerate().take(2) {
            self.shared.returns[r].gain.set(if bus.mute {
                0.0
            } else {
                db_to_gain(bus.volume_db)
            });
            self.write_inserts(&bus.fx);
        }
        self.write_inserts(&project.master.inserts);
        self.shared
            .master_gain
            .set(db_to_gain(project.master.volume_db));
        let fpb = self.sample_rate * project.seconds_per_beat();
        self.shared.loop_on.store(project.loop_on, Relaxed);
        self.shared
            .loop_start
            .store((project.loop_range.0.max(0.0) as f64 * fpb) as u64, Relaxed);
        self.shared
            .loop_end
            .store((project.loop_range.1.max(0.0) as f64 * fpb) as u64, Relaxed);
        self.shared.metronome.store(project.metronome, Relaxed);
    }

    fn write_inserts(&self, inserts: &[Insert]) {
        for ins in inserts {
            if let Some(h) = self.fx.get(&ins.id) {
                h.enabled.store(ins.enabled, Relaxed);
                let specs = ins.kind.specs();
                for (i, v) in ins.params.iter().enumerate() {
                    h.params.set(i, specs.get(i).map_or(*v, |s| s.clamp(*v)));
                }
            }
        }
    }

    /// Live peak levels of a track since the last call (linear).
    pub fn take_track_peak(&self, id: u64) -> [f32; 2] {
        self.tracks.get(&id).map_or([0.0; 2], |h| {
            [h.shared.peak[0].take(), h.shared.peak[1].take()]
        })
    }

    pub fn set_live_track(&self, id: Option<u64>) {
        self.shared
            .live_track
            .store(id.unwrap_or(NO_TRACK), Relaxed);
    }

    /// Build the immutable arrangement snapshot.
    pub fn build_song(&mut self, project: &Project, pool: &mut Pool) -> Song {
        build_song(project, pool, self.sample_rate, |id| {
            self.tracks.get(&id).map(|h| h.shared.clone())
        })
    }
}

/// Snapshot `project` at `sample_rate`. `shared` supplies each track's live
/// controls (offline renders pass fresh ones).
pub fn build_song(
    project: &Project,
    pool: &mut Pool,
    sample_rate: f64,
    shared: impl Fn(u64) -> Option<Arc<TrackShared>>,
) -> Song {
    let fpb = sample_rate * project.seconds_per_beat();
    let frame = |beat: f32| (beat.max(0.0) as f64 * fpb).round() as u64;
    let mut tracks = Vec::with_capacity(project.tracks.len());
    for t in &project.tracks {
        let mut events = Vec::new();
        let mut audio = Vec::new();
        for c in t.clips.iter().filter(|c| !c.muted) {
            match &c.data {
                ClipData::Midi { notes } => {
                    for n in notes.iter().filter(|n| n.start < c.len && n.start >= 0.0) {
                        let on = frame(c.start + n.start);
                        let off = frame(c.start + (n.start + n.len).min(c.len)).max(on + 1);
                        let velocity = (n.velocity.clamp(0.0, 1.0) * 127.0)
                            .round()
                            .clamp(1.0, 127.0) as u8;
                        events.push(SeqEvent {
                            frame: on,
                            key: n.key.min(127),
                            velocity,
                        });
                        events.push(SeqEvent {
                            frame: off,
                            key: n.key.min(127),
                            velocity: 0,
                        });
                    }
                }
                ClipData::Audio {
                    source,
                    offset,
                    gain_db,
                } => {
                    if let Ok(m) = pool.load(source) {
                        let start = frame(c.start);
                        let end = frame(c.end());
                        let src = (offset.max(0.0) * sample_rate).round() as u64;
                        if end > start && (src as usize) < m.data.frames {
                            audio.push(AudioClipRt {
                                start,
                                end,
                                source: src,
                                data: m.data.clone(),
                                gain: db_to_gain(*gain_db),
                            });
                        }
                    }
                }
            }
        }
        // offs before ons at the same frame so retriggers work
        events.sort_by_key(|e| (e.frame, e.velocity > 0));
        let mut automation: [Vec<(u64, f32)>; 4] = Default::default();
        for lane in &t.automation {
            automation[lane.target.index()] = lane
                .points
                .iter()
                .map(|p| (frame(p.beat), p.value.clamp(0.0, 1.0)))
                .collect();
        }
        let _ = AutoTarget::ALL;
        tracks.push(SongTrack {
            id: t.id,
            shared: shared(t.id).unwrap_or_default(),
            events,
            audio,
            automation,
        });
    }
    Song {
        sample_rate,
        frames_per_beat: fpb,
        beats_per_bar: project.beats_per_bar.max(1),
        tracks,
    }
}
