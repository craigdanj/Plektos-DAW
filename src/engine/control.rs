//! The UI thread's side of the engine: builds snapshots, instruments and
//! insert chains when the project's structure changes, and mirrors live
//! controls into atomics every frame.

use super::fx::{Chain, FxHandle, FxUnit};
use super::instruments::Instrument;
use super::shared::{ParamBlock, Shared, TrackShared, NO_TRACK};
use super::*;
use crate::media::Pool;
use crate::params::{FxKind, InstrumentKind, ParamSpec};
use crate::plugins::{self, Host, PluginRef};
use crate::project::{AutoTarget, ClipData, Insert, Project, TrackKind};
use soniclaw::dsp::Sample;
use soniclaw::host::studio::Owner;
use std::collections::HashMap;
use std::sync::atomic::Ordering::{self, Relaxed};

struct TrackHandles {
    shared: Arc<TrackShared>,
    kind: InstrumentKind,
    params: Arc<ParamBlock>,
    /// (sample path, root note) the sampler was built with.
    sample: Option<(String, u8)>,
    sample_loaded: bool,
    plugin: Option<PluginRef>,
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
    /// CLAP/VST3 instances.
    pub plugins: Host,
    /// Commands successfully queued.
    sent: u64,
    send_failed: bool,
    /// Plug-in owners waiting for the engine to release their processors,
    /// with the command count after which that has happened.
    retired: Vec<(u64, Owner)>,
}

/// Queue sizes.
const COMMANDS: usize = 1024;
const GARBAGE: usize = 1024;

impl Controller {
    /// A connected controller/engine pair. Start the engine on a device (or
    /// a preview thread), then call [`Controller::sync`] every UI frame.
    pub fn new(sample_rate: f64) -> (Controller, Engine) {
        Self::with_mode(sample_rate, false)
    }

    /// For offline rendering: plug-ins run in their offline (non-real-time) mode.
    pub fn offline(sample_rate: f64) -> (Controller, Engine) {
        Self::with_mode(sample_rate, true)
    }

    fn with_mode(sample_rate: f64, offline: bool) -> (Controller, Engine) {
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
            plugins: Host::new(
                ProcessSpec {
                    sample_rate,
                    max_block_frames: MAX_BLOCK,
                    channels: 2,
                },
                offline,
            ),
            sent: 0,
            send_failed: false,
            retired: Vec::new(),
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
        if self.commands.push(c).is_ok() {
            self.sent += 1;
        } else {
            self.send_failed = true;
        }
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
            if let Some(r) = ins.plugin.as_ref().filter(|_| ins.kind == FxKind::Plugin) {
                match self
                    .plugins
                    .instantiate(&plugins::insert_key(ins.id), r, false)
                {
                    Ok((proc, latency)) => {
                        let (unit, handle) =
                            FxUnit::native(ins.id, proc, latency, self.fx.get(&ins.id));
                        self.fx.insert(ins.id, handle);
                        chain.push(unit);
                    }
                    Err(e) => self.notes.push(e),
                }
                continue;
            }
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
        // read before draining: every processor retired by command <= applied is queued
        let applied = self.shared.applied.load(Ordering::Acquire);
        while let Ok(g) = self.garbage.pop() {
            drop(g);
        }
        self.retired.retain(|(seq, _)| *seq > applied);
        let sr = self.sample_rate as f32;
        self.plugins.seed(&project.plugin_states);
        self.plugins.set_tempo(project.bpm as f64);
        let stale_chain = |h: &Host, inserts: &[Insert]| {
            inserts
                .iter()
                .any(|i| i.plugin.is_some() && h.is_stale(&plugins::insert_key(i.id)))
        };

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
            let want_plugin = t
                .instrument
                .plugin
                .clone()
                .filter(|_| t.instrument.kind == InstrumentKind::Plugin);
            let rebuild = existing.is_none_or(|h| {
                h.kind != t.instrument.kind || h.sample != want_sample || h.plugin != want_plugin
            }) || late_sample
                || (want_plugin.is_some() && self.plugins.is_stale(&plugins::instrument_key(t.id)));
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
                let key = plugins::instrument_key(t.id);
                let instrument = match &want_plugin {
                    Some(r) => match self.plugins.instantiate(&key, r, true) {
                        Ok((proc, _)) => Instrument::Native(proc),
                        Err(e) => {
                            self.notes.push(e);
                            Instrument::None
                        }
                    },
                    None => {
                        if self.plugins.slot(&key).is_some() {
                            self.plugins.remove(&key);
                        }
                        Instrument::build(t.instrument.kind, params.clone(), sample, sr)
                    }
                };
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
                        plugin: want_plugin,
                        chain: chain_sig,
                    },
                );
            } else if existing.is_some_and(|h| h.chain != chain_sig)
                || stale_chain(&self.plugins, &t.inserts)
            {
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
            if !self.built || self.return_chains[r] != sig || stale_chain(&self.plugins, &bus.fx) {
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
        if !self.built
            || self.master_chain != sig
            || stale_chain(&self.plugins, &project.master.inserts)
        {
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

        // ---- plug-ins no longer in the project
        if !self.plugins.is_empty() {
            let keys = plugins::project_keys(project);
            let gone: Vec<String> = self
                .plugins
                .keys()
                .filter(|k| !keys.contains(k))
                .cloned()
                .collect();
            for k in gone {
                self.plugins.remove(&k);
            }
        }
        let retiring = self.plugins.take_retiring();
        if self.send_failed {
            // the engine may still hold their processors: never unload them
            retiring.into_iter().for_each(std::mem::forget);
            self.send_failed = false;
        } else {
            let seq = self.sent;
            self.retired.extend(retiring.into_iter().map(|o| (seq, o)));
        }
        self.plugins.poll();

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

    /// Capture every plug-in's state for saving or a bounce. Their processing
    /// stops; the next [`Controller::sync`] reloads them with that state.
    pub fn snapshot_plugins(&mut self, project: &Project) -> plugins::PluginStates {
        if self.plugins.is_empty() {
            return project.plugin_states.clone();
        }
        self.plugins.snapshot_all();
        let mut s = self.plugins.states_for(project);
        // keep states of slots that failed to load, rather than losing them
        for (k, b) in &project.plugin_states.0 {
            s.0.entry(k.clone()).or_insert_with(|| b.clone());
        }
        s
    }

    /// A different project was opened: forget cached plug-in states.
    pub fn reset_plugins(&mut self) {
        self.plugins.reset_states();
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

impl Drop for Controller {
    fn drop(&mut self) {
        let owners: Vec<Owner> = self
            .retired
            .drain(..)
            .map(|(_, o)| o)
            .chain(self.plugins.take_all())
            .collect();
        if !self.shared.engine_gone.load(Ordering::Acquire) {
            // the engine still runs their processors: unloading would crash it
            owners.into_iter().for_each(std::mem::forget);
        }
    }
}

#[cfg(test)]
mod tests {
    //! Plug-in delay compensation, with a stand-in "plug-in" that delays by a fixed amount.
    use super::*;
    use crate::params::InstrumentKind;
    use crate::project::{Clip, MidiNote};
    use soniclaw::core::{AudioBuffer, ProcessContext, Transport};

    struct Delay {
        line: Vec<f32>,
        pos: usize,
    }
    impl AudioProcessor for Delay {
        fn prepare(&mut self, _: ProcessSpec) -> Result<(), Error> {
            Ok(())
        }
        fn reset(&mut self) {}
        fn latency_frames(&self) -> usize {
            self.line.len() / 2
        }
        fn process(&mut self, b: &mut AudioBuffer<'_>, _: &ProcessContext<'_>) {
            for x in b.samples_mut() {
                std::mem::swap(x, &mut self.line[self.pos]);
                self.pos = (self.pos + 1) % self.line.len();
            }
        }
    }

    const SR: f64 = 48_000.0;

    fn project(beat: f32) -> Project {
        let mut p = Project {
            bpm: 120.0,
            ..Project::default()
        };
        p.master.inserts.clear();
        let t = p.add_track(TrackKind::Instrument, InstrumentKind::Synth, "S");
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
                    start: beat,
                    len: 0.5,
                    velocity: 1.0,
                }],
            },
        });
        p
    }

    /// Render `frames` with a delaying insert of `latency` frames on track 0.
    fn run(p: &Project, latency: usize, frames: usize) -> Vec<f32> {
        let mut pool = Pool::new(SR as u32);
        let (mut ctrl, mut engine) = Controller::new(SR);
        engine
            .prepare(ProcessSpec {
                sample_rate: SR,
                max_block_frames: MAX_BLOCK,
                channels: 2,
            })
            .unwrap();
        ctrl.sync(p, &mut pool);
        if latency > 0 {
            let (unit, _) = FxUnit::native(
                999,
                Box::new(Delay {
                    line: vec![0.0; latency * 2],
                    pos: 0,
                }),
                latency,
                None,
            );
            ctrl.send(Command::Chain(
                ChainTarget::Track(p.tracks[0].id),
                Box::new(vec![unit]),
            ));
        }
        ctrl.play();
        let mut out = vec![0.0; frames * 2];
        for block in out.chunks_mut(MAX_BLOCK * 2) {
            let mut b = AudioBuffer::new(block, 2).unwrap();
            engine.process(
                &mut b,
                &ProcessContext {
                    events: &[],
                    transport: Transport::default(),
                },
            );
            ctrl.sync(p, &mut pool);
        }
        out
    }

    fn onset(d: &[f32], from: usize) -> usize {
        from + d[from * 2..]
            .chunks_exact(2)
            .position(|f| f[0].abs() > 1e-4)
            .expect("sound")
    }

    #[test]
    fn delayed_tracks_play_early_to_stay_in_time() {
        let p = project(1.0);
        let beat = (SR * 0.5) as usize; // beat 1 at 120 bpm
                                        // the synth's attack crosses the threshold a few frames in
        let expected = onset(&run(&p, 0, beat * 2), 0);
        assert!(expected.abs_diff(beat) < 16);
        for latency in [100, 1024, 1500] {
            let out = run(&p, latency, beat * 2);
            assert_eq!(onset(&out, 0), expected, "latency {latency}");
        }
    }

    #[test]
    fn compensation_wraps_around_the_loop() {
        // note on the loop's downbeat: every pass must start on time
        let mut p = project(0.0);
        p.loop_on = true;
        p.loop_range = (0.0, 2.0);
        let len = SR as usize; // 2 beats
        let latency = 1024;
        // the note is short: the loop end is silent, so this finds each new attack
        let onsets = |out: &[f32]| -> Vec<usize> {
            (0..3)
                .map(|k| onset(out, (k * len).saturating_sub(64)))
                .collect()
        };
        let r0 = run(&p, 0, len * 3 + 4096);
        let reference = onsets(&r0);
        assert!(reference[0] < 16 && reference[1].abs_diff(len) < 16);
        let got = onsets(&run(&p, latency, len * 3 + 4096));
        assert_eq!(got, reference, "every pass starts on time");
    }
}
