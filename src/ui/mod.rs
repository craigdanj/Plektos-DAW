//! The Plektos window: menu, transport, browser, arrangement and the lower
//! editor / mixer / device panels. All controls are crug widgets.

mod arrange;
pub mod common;
mod devices;
mod dialogs;
mod editor;
pub mod history;
mod mixer;
mod plugins;
pub mod settings;

pub use common::fmt_pan;

use crate::audio::{Audio, DeviceChoice};
use crate::engine::control::Controller;
use crate::engine::shared::NO_TRACK;
use crate::media::Pool;
use crate::params::{FxKind, InstrumentKind};
use crate::project::*;
use common::*;
use crug::prelude::*;
use crug::{Accent, TimelineTool, TimelineView, TransportAction};
use egui::{Color32, Key, RichText, Ui, Vec2};
use history::History;
use settings::Settings;
use soniclaw::dsp::advanced::spectral::{Complex32, FftProcessor};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Editor,
    Mixer,
    Device,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceTarget {
    Track(u64),
    Return(usize),
    Master,
}

#[derive(Default)]
struct Recording {
    notes: Vec<(u64, u8, u8)>,
    audio: Vec<f32>,
    audio_start: Option<u64>,
    midi_track: Option<u64>,
    audio_track: Option<u64>,
    end: u64,
}

pub struct Options {
    pub project: Option<PathBuf>,
    pub no_audio: bool,
    pub screenshot: Option<String>,
    pub tab: Option<String>,
    pub demo: bool,
    pub play: bool,
}

const SPECTRUM_FFT: usize = 2048;
/// Width of the transport's input section (clip chip, trim knob, meters).
const INPUT_SECTION_W: f32 = 196.0;
const SPECTRUM_BINS: usize = 160;

pub struct App {
    pub(crate) project: Project,
    pub(crate) path: Option<PathBuf>,
    saved: Project,
    pub(crate) pool: Pool,
    pub(crate) audio: Audio,
    pub(crate) ctrl: Controller,
    pub(crate) history: History,
    pub(crate) settings: Settings,
    pub(crate) view: TimelineView,
    pub(crate) tool: TimelineTool,
    pub(crate) follow: bool,
    pub(crate) selected_track: Option<u64>,
    pub(crate) selected: Vec<u64>,
    pub(crate) editor_clip: Option<u64>,
    pub(crate) tab: Tab,
    pub(crate) device: Option<DeviceTarget>,
    record_enabled: bool,
    rec: Option<Recording>,
    pub(crate) meters: HashMap<u64, [f32; 2]>,
    pub(crate) master_meter: [f32; 2],
    pub(crate) return_meters: [[f32; 2]; 2],
    pub(crate) input_meter: [f32; 2],
    pub(crate) scope: Vec<(f32, f32)>,
    tap_ring: Vec<f32>,
    pub(crate) spectrum: Vec<f32>,
    fft: Option<FftProcessor>,
    pub(crate) vu: crug::VuBallistics,
    status: String,
    status_time: f64,
    pub(crate) show_settings: bool,
    pub(crate) show_export: bool,
    pub(crate) show_about: bool,
    pub(crate) export: dialogs::ExportState,
    pub(crate) qwerty: bool,
    pub(crate) octave: i32,
    held_keys: Vec<(Key, u8)>,
    clipboard: Vec<Clip>,
    pub(crate) context: Option<(Option<usize>, Option<u64>, f32)>,
    screenshot: Option<(String, u32)>,
    pub(crate) editor_zoom: f32,
    pub(crate) editor_snap: f32,
    pub(crate) drum_view_roll: bool,
    pub(crate) pending_devices: Option<dialogs::DeviceLists>,
    last_title: String,
    pub(crate) sel_eq_band: usize,
    /// Devices panel: 0 = instrument, 1 = effects.
    pub(crate) device_view: usize,
    /// Last frame's lower-panel rect (the piano roll owns Delete while hovered).
    lower_rect: egui::Rect,
    clip_reported: bool,
    /// Interleaved input captured during a latency calibration.
    pub(crate) calibration: Option<Vec<f32>>,
    pub(crate) calibration_result: Option<Result<String, String>>,
    /// Scanned CLAP/VST3 plug-ins.
    pub(crate) catalog: crate::plugins::Catalog,
    pub(crate) show_plugins: bool,
    pub(crate) plugin_search: String,
    /// Parameter filter text per plug-in slot.
    pub(crate) plugin_filters: HashMap<String, String>,
    /// A plug-in was tweaked since the last save (its state lives in the plug-in).
    pub(crate) plugins_dirty: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: Options) -> Self {
        let settings = Settings::load();
        let theme = settings.theme();
        theme.apply_to_egui(&cc.egui_ctx);
        crug::set_theme(&cc.egui_ctx, theme);
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);

        let mut audio = Audio::new();
        let choice = DeviceChoice {
            output: settings.output.clone(),
            input: settings.input.clone(),
            mono_input: settings.mono_input,
            sample_rate: settings.sample_rate,
        };
        let ctrl = audio.start(choice, !opts.no_audio);
        let pool = Pool::new(audio.sample_rate);
        let mut app = Self {
            project: Project::default(),
            path: None,
            saved: Project::default(),
            pool,
            audio,
            ctrl,
            history: History::new(&Project::default()),
            settings,
            view: TimelineView {
                px_per_beat: 22.0,
                snap: 1.0,
                ..Default::default()
            },
            tool: TimelineTool::Pointer,
            follow: true,
            selected_track: None,
            selected: Vec::new(),
            editor_clip: None,
            tab: Tab::Editor,
            device: None,
            record_enabled: false,
            rec: None,
            meters: HashMap::new(),
            master_meter: [0.0; 2],
            return_meters: [[0.0; 2]; 2],
            input_meter: [0.0; 2],
            scope: Vec::new(),
            tap_ring: Vec::with_capacity(SPECTRUM_FFT * 2),
            spectrum: vec![0.0; SPECTRUM_BINS],
            fft: FftProcessor::new(SPECTRUM_FFT).ok(),
            vu: crug::VuBallistics::default(),
            status: String::new(),
            status_time: 0.0,
            show_settings: false,
            show_export: false,
            show_about: false,
            export: dialogs::ExportState::default(),
            qwerty: false,
            octave: 4,
            held_keys: Vec::new(),
            clipboard: Vec::new(),
            context: None,
            screenshot: opts.screenshot.map(|p| (p, 40)),
            editor_zoom: 48.0,
            editor_snap: 0.25,
            drum_view_roll: false,
            pending_devices: None,
            last_title: String::new(),
            sel_eq_band: 0,
            device_view: 0,
            lower_rect: egui::Rect::NOTHING,
            clip_reported: false,
            calibration: None,
            calibration_result: None,
            catalog: crate::plugins::Catalog::load(settings::home().join("plugins.json")),
            show_plugins: false,
            plugin_search: String::new(),
            plugin_filters: HashMap::new(),
            plugins_dirty: false,
        };
        if app.catalog.registry.entries.is_empty() && app.catalog.registry.quarantine.is_empty() {
            // first run: look for installed plug-ins in the background
            app.catalog.start_scan(false);
        }
        if let Some(name) = app.settings.midi.clone() {
            if let Err(e) = app.audio.connect_midi(Some(name)) {
                app.notify(e);
            }
        }
        let loaded = match opts.project {
            Some(p) => app.open(&p).map_err(|e| app.notify(e)).is_ok(),
            None if !opts.demo => match app.settings.last_project.clone() {
                Some(p) if Path::new(&p).exists() => app.open(Path::new(&p)).is_ok(),
                _ => false,
            },
            None => false,
        };
        if !loaded {
            app.load_demo();
        }
        app.tab = match opts.tab.as_deref() {
            Some("mixer") => Tab::Mixer,
            Some("device") => Tab::Device,
            _ => Tab::Editor,
        };
        if opts.play {
            app.ctrl.play();
        }
        let status = app.audio.status.clone();
        app.notify(status);
        app
    }

    // ------------------------------------------------------------------
    // helpers

    pub(crate) fn notify(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_time = 0.0;
    }

    pub(crate) fn frames_per_beat(&self) -> f64 {
        self.ctrl.sample_rate * self.project.seconds_per_beat()
    }
    pub(crate) fn position_beats(&self) -> f32 {
        (self.ctrl.position() as f64 / self.frames_per_beat()) as f32
    }
    pub(crate) fn locate(&mut self, beat: f32) {
        let f = (beat.max(0.0) as f64 * self.frames_per_beat()) as u64;
        self.ctrl.locate(f);
    }
    pub(crate) fn track_index(&self, id: u64) -> Option<usize> {
        self.project.tracks.iter().position(|t| t.id == id)
    }
    pub(crate) fn select_track(&mut self, id: u64) {
        self.selected_track = Some(id);
        if !matches!(
            self.device,
            Some(DeviceTarget::Return(_)) | Some(DeviceTarget::Master)
        ) || self.tab != Tab::Device
        {
            self.device = Some(DeviceTarget::Track(id));
        }
    }

    fn media_dir(&self) -> PathBuf {
        match &self.path {
            Some(p) => p
                .parent()
                .map(|d| d.join("Audio"))
                .unwrap_or_else(|| settings::home().join("recordings")),
            None => settings::home().join("recordings"),
        }
    }

    // ------------------------------------------------------------------
    // files

    pub(crate) fn load_demo(&mut self) {
        let dir = settings::home().join("demo");
        let p = crate::demo::demo_project(Some(&dir));
        self.set_project(p, None);
        self.selected_track = self.project.tracks.get(1).map(|t| t.id);
        self.editor_clip = self
            .project
            .tracks
            .get(1)
            .and_then(|t| t.clips.first())
            .map(|c| c.id);
        self.device = self.selected_track.map(DeviceTarget::Track);
    }

    pub(crate) fn new_project(&mut self) {
        let mut p = Project::default();
        p.add_track(TrackKind::Instrument, InstrumentKind::Drums, "Drums");
        p.add_track(TrackKind::Instrument, InstrumentKind::Synth, "Synth");
        p.add_track(TrackKind::Audio, InstrumentKind::None, "Audio");
        self.set_project(p, None);
        self.selected_track = self.project.tracks.first().map(|t| t.id);
        self.device = self.selected_track.map(DeviceTarget::Track);
        self.notify("New project");
    }

    fn set_project(&mut self, p: Project, path: Option<PathBuf>) {
        self.ctrl.stop();
        self.ctrl.locate(0);
        self.ctrl.reset_plugins();
        self.plugins_dirty = false;
        self.project = p;
        self.saved = self.project.clone();
        self.pool.base = path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));
        self.pool.forget_errors();
        self.path = path;
        self.history.reset(&self.project);
        self.selected.clear();
        self.editor_clip = None;
        self.selected_track = None;
        self.device = None;
        self.view.start = 0.0;
        self.view.beats_per_bar = self.project.beats_per_bar;
        let missing = self.pool.load_all(&self.project.media());
        if !missing.is_empty() {
            self.notify(format!("Missing audio: {}", missing.join("; ")));
        }
    }

    pub(crate) fn open(&mut self, path: &Path) -> Result<(), String> {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("Open {}: {e}", path.display()))?;
        let p: Project =
            serde_json::from_str(&text).map_err(|e| format!("Not a Plektos project ({e})"))?;
        if p.version > FORMAT_VERSION {
            return Err("This project was saved by a newer Plektos".into());
        }
        self.set_project(p, Some(path.to_path_buf()));
        self.selected_track = self.project.tracks.first().map(|t| t.id);
        self.device = self.selected_track.map(DeviceTarget::Track);
        let s = path.to_string_lossy().into_owned();
        self.settings.add_recent(&s);
        self.settings.save();
        self.notify(format!("Opened {}", path.display()));
        Ok(())
    }

    pub(crate) fn save(&mut self, path: Option<PathBuf>) {
        let path = match path.or_else(|| self.path.clone()) {
            Some(p) => p,
            None => match rfd::FileDialog::new()
                .add_filter("Plektos project", &["plektos"])
                .set_file_name(format!("{}.plektos", self.project.name))
                .save_file()
            {
                Some(p) => p,
                None => return,
            },
        };
        let path = if path.extension().is_none() {
            path.with_extension("plektos")
        } else {
            path
        };
        // copy recordings made before the first save next to the project
        if self.path.is_none() {
            if let Some(dir) = path.parent() {
                self.adopt_recordings(&dir.join("Audio"));
            }
        }
        if let Some(stem) = path.file_stem() {
            self.project.name = stem.to_string_lossy().into_owned();
        }
        // plug-in state lives inside the plug-ins: capture it into the file
        let mut doc = self.project.clone();
        doc.plugin_states = self.ctrl.snapshot_plugins(&self.project);
        match serde_json::to_string_pretty(&doc)
            .map_err(|e| e.to_string())
            .and_then(|s| std::fs::write(&path, s).map_err(|e| e.to_string()))
        {
            Ok(()) => {
                self.saved = self.project.clone();
                self.plugins_dirty = false;
                self.pool.base = path.parent().map(|d| d.to_path_buf());
                self.path = Some(path.clone());
                let s = path.to_string_lossy().into_owned();
                self.settings.add_recent(&s);
                self.settings.save();
                self.notify(format!("Saved {}", path.display()));
            }
            Err(e) => self.notify(format!("Save failed: {e}")),
        }
    }

    /// Move takes recorded in the scratch folder into the project's Audio folder.
    fn adopt_recordings(&mut self, audio_dir: &Path) {
        let scratch = settings::home().join("recordings");
        for t in self.project.tracks.iter_mut() {
            for c in t.clips.iter_mut() {
                if let ClipData::Audio { source, .. } = &mut c.data {
                    let p = PathBuf::from(&*source);
                    if p.starts_with(&scratch) {
                        if let Some(name) = p.file_name() {
                            let _ = std::fs::create_dir_all(audio_dir);
                            let dest = audio_dir.join(name);
                            if std::fs::copy(&p, &dest).is_ok() {
                                *source = format!("Audio/{}", name.to_string_lossy());
                            }
                        }
                    }
                }
            }
        }
        self.pool.forget_errors();
    }

    pub(crate) fn open_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            // projects saved under the app's earlier names
            .add_filter("Plektos project", &["plektos", "nebular", "cadence"])
            .pick_file()
        {
            if let Err(e) = self.open(&p) {
                self.notify(e);
            }
        }
    }

    /// Ask for WAV files and place them on `track` (or a new audio track) at `beat`.
    pub(crate) fn import_audio(&mut self, track: Option<u64>, beat: f32) {
        let Some(files) = rfd::FileDialog::new()
            .add_filter("WAV audio", &["wav", "wave"])
            .pick_files()
        else {
            return;
        };
        for f in files {
            self.place_audio_file(&f, track, beat);
        }
    }

    pub(crate) fn place_audio_file(&mut self, f: &Path, track: Option<u64>, beat: f32) {
        let src = f.to_string_lossy().into_owned();
        let media = match self.pool.load(&src) {
            Ok(m) => m,
            Err(e) => {
                self.notify(format!("{}: {e}", f.display()));
                return;
            }
        };
        let spb = self.project.seconds_per_beat();
        let len = (media.seconds / spb) as f32;
        let tid = match track.filter(|id| {
            self.project
                .track(*id)
                .is_some_and(|t| t.kind == TrackKind::Audio)
        }) {
            Some(id) => id,
            None => {
                let name = f
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Audio".into());
                self.project
                    .add_track(TrackKind::Audio, InstrumentKind::None, &name)
            }
        };
        let id = self.project.id();
        let name = f
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(t) = self.project.track_mut(tid) {
            t.clips.push(Clip {
                id,
                start: beat.max(0.0),
                len,
                name,
                muted: false,
                data: ClipData::Audio {
                    source: src,
                    offset: 0.0,
                    gain_db: 0.0,
                },
            });
        }
        self.history.label("Import audio");
        self.selected = vec![id];
        self.editor_clip = Some(id);
        self.select_track(tid);
    }

    // ------------------------------------------------------------------
    // tracks and clips

    pub(crate) fn add_track(&mut self, kind: TrackKind, inst: InstrumentKind) {
        let n = self
            .project
            .tracks
            .iter()
            .filter(|t| t.instrument.kind == inst && t.kind == kind)
            .count()
            + 1;
        let name = match (kind, inst) {
            (TrackKind::Audio, _) => format!("Audio {n}"),
            (_, InstrumentKind::Drums) => format!("Drums {n}"),
            (_, InstrumentKind::Sampler) => format!("Sampler {n}"),
            _ => format!("Synth {n}"),
        };
        let id = self.project.add_track(kind, inst, &name);
        if inst == InstrumentKind::Sampler {
            if let Some(t) = self.project.track_mut(id) {
                t.instrument.sample = Some(
                    settings::home()
                        .join("demo")
                        .join("demo-texture.wav")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
        self.history.label("Add track");
        self.select_track(id);
    }

    pub(crate) fn delete_track(&mut self, id: u64) {
        self.project.tracks.retain(|t| t.id != id);
        self.history.label("Delete track");
        if self.selected_track == Some(id) {
            self.selected_track = self.project.tracks.first().map(|t| t.id);
        }
        if self.device == Some(DeviceTarget::Track(id)) {
            self.device = self.selected_track.map(DeviceTarget::Track);
        }
        self.selected
            .retain(|c| self.project.find_clip(*c).is_some());
        if self
            .editor_clip
            .is_some_and(|c| self.project.find_clip(c).is_none())
        {
            self.editor_clip = None;
        }
    }

    pub(crate) fn duplicate_track(&mut self, id: u64) {
        let Some(i) = self.track_index(id) else {
            return;
        };
        let mut t = self.project.tracks[i].clone();
        t.id = self.project.id();
        t.name = format!("{} copy", t.name);
        for c in t.clips.iter_mut() {
            c.id = self.project.id();
        }
        for ins in t.inserts.iter_mut() {
            ins.id = self.project.id();
        }
        t.solo = false;
        t.arm = false;
        let nid = t.id;
        self.project.tracks.insert(i + 1, t);
        self.history.label("Duplicate track");
        self.select_track(nid);
    }

    pub(crate) fn delete_selected_clips(&mut self) {
        if self.selected.is_empty() {
            return;
        }
        let sel = self.selected.clone();
        for t in self.project.tracks.iter_mut() {
            t.clips.retain(|c| !sel.contains(&c.id));
        }
        self.history.label("Delete clips");
        if self.editor_clip.is_some_and(|c| sel.contains(&c)) {
            self.editor_clip = None;
        }
        self.selected.clear();
    }

    /// Copy of `id` with a new id, placed right after it.
    pub(crate) fn duplicate_clip(&mut self, id: u64, in_place: bool) -> Option<u64> {
        let (ti, ci) = self.project.find_clip(id)?;
        let mut c = self.project.tracks[ti].clips[ci].clone();
        let nid = self.project.id();
        c.id = nid;
        if !in_place {
            c.start += c.len;
        }
        self.project.tracks[ti].clips.push(c);
        Some(nid)
    }

    pub(crate) fn duplicate_selected(&mut self) {
        let sel = self.selected.clone();
        let new: Vec<u64> = sel
            .iter()
            .filter_map(|id| self.duplicate_clip(*id, false))
            .collect();
        if !new.is_empty() {
            self.history.label("Duplicate clips");
            self.selected = new;
        }
    }

    pub(crate) fn split_clip(&mut self, id: u64, beat: f32) {
        let spb = self.project.seconds_per_beat();
        let Some((ti, ci)) = self.project.find_clip(id) else {
            return;
        };
        let c = self.project.tracks[ti].clips[ci].clone();
        if beat <= c.start + 1e-3 || beat >= c.end() - 1e-3 {
            return;
        }
        let cut = beat - c.start;
        let mut right = c.clone();
        right.id = self.project.id();
        right.start = beat;
        right.len = c.len - cut;
        let left = &mut self.project.tracks[ti].clips[ci];
        left.len = cut;
        match (&mut left.data, &mut right.data) {
            (ClipData::Midi { notes: ln }, ClipData::Midi { notes: rn }) => {
                ln.retain(|n| n.start < cut);
                for n in ln.iter_mut() {
                    n.len = n.len.min(cut - n.start);
                }
                rn.retain(|n| n.start >= cut);
                for n in rn.iter_mut() {
                    n.start -= cut;
                }
            }
            (_, ClipData::Audio { offset, .. }) => *offset += cut as f64 * spb,
            _ => {}
        }
        self.project.tracks[ti].clips.push(right);
        self.history.label("Split clip");
    }

    pub(crate) fn split_selected_at_playhead(&mut self) {
        let b = self.position_beats();
        for id in self.selected.clone() {
            self.split_clip(id, b);
        }
    }

    pub(crate) fn copy_selected(&mut self) {
        self.clipboard = self
            .selected
            .iter()
            .filter_map(|id| self.project.clip(*id).cloned())
            .collect();
        let n = self.clipboard.len();
        self.notify(format!("Copied {n} clip{}", if n == 1 { "" } else { "s" }));
    }

    pub(crate) fn paste(&mut self, track: Option<u64>, beat: f32) {
        if self.clipboard.is_empty() {
            return;
        }
        let first = self
            .clipboard
            .iter()
            .map(|c| c.start)
            .fold(f32::MAX, f32::min);
        let mut new = Vec::new();
        for c in self.clipboard.clone() {
            // keep each clip on a compatible track
            let tid = track
                .filter(|t| {
                    self.project
                        .track(*t)
                        .is_some_and(|t| (t.kind == TrackKind::Audio) == !c.is_midi())
                })
                .or_else(|| {
                    self.project
                        .tracks
                        .iter()
                        .find(|t| t.clips.iter().any(|x| x.id == c.id))
                        .map(|t| t.id)
                });
            let Some(tid) = tid else { continue };
            let mut c = c;
            c.id = self.project.id();
            c.start = beat + (c.start - first);
            new.push(c.id);
            if let Some(t) = self.project.track_mut(tid) {
                t.clips.push(c);
            }
        }
        self.history.label("Paste");
        self.selected = new;
    }

    pub(crate) fn new_midi_clip(&mut self, track: u64, start: f32, len: f32) {
        let id = self.project.id();
        let n = self.project.track(track).map_or(0, |t| t.clips.len()) + 1;
        if let Some(t) = self.project.track_mut(track) {
            if t.kind != TrackKind::Instrument {
                return;
            }
            t.clips.push(Clip {
                id,
                start,
                len,
                name: format!("{} {n}", t.name),
                muted: false,
                data: ClipData::Midi { notes: Vec::new() },
            });
        }
        self.history.label("New clip");
        self.selected = vec![id];
        self.editor_clip = Some(id);
        self.tab = Tab::Editor;
    }

    // ------------------------------------------------------------------
    // transport and recording

    fn toggle_play(&mut self) {
        if self.ctrl.playing() {
            self.ctrl.stop();
        } else {
            self.ctrl.play();
        }
    }

    fn live_track(&self) -> Option<u64> {
        let armed = self
            .project
            .tracks
            .iter()
            .find(|t| t.arm && t.kind == TrackKind::Instrument)
            .map(|t| t.id);
        armed.or_else(|| {
            self.selected_track.filter(|id| {
                self.project
                    .track(*id)
                    .is_some_and(|t| t.kind == TrackKind::Instrument)
            })
        })
    }

    fn record_audio_track(&self) -> Option<u64> {
        self.project
            .tracks
            .iter()
            .find(|t| t.arm && t.kind == TrackKind::Audio)
            .map(|t| t.id)
    }

    fn poll_engine(&mut self, dt: f32) {
        let playing = self.ctrl.playing();
        let sh = &self.ctrl.shared;
        sh.input_gain
            .set(10f32.powf(self.settings.input_trim_db.clamp(-24.0, 24.0) / 20.0));
        let clipped = sh.input_clip.load(Relaxed);
        if clipped
            && !self.clip_reported
            && self.rec.as_ref().is_some_and(|r| r.audio_track.is_some())
        {
            self.notify("Input clipped while recording: lower the gain on your audio interface (TRIM can't undo converter clipping)");
            self.clip_reported = true;
        }
        if !clipped {
            self.clip_reported = false;
        }
        let live = self.live_track();
        self.ctrl.set_live_track(live);
        let audio_track = if self.audio.duplex {
            self.record_audio_track()
        } else {
            None
        };
        self.ctrl
            .shared
            .record_audio_track
            .store(audio_track.unwrap_or(NO_TRACK), Relaxed);
        self.ctrl
            .shared
            .recording
            .store(self.record_enabled, Relaxed);
        let want = self.record_enabled && playing;
        if want && self.rec.is_none() {
            self.rec = Some(Recording {
                midi_track: live,
                audio_track,
                ..Default::default()
            });
            if live.is_none() && audio_track.is_none() {
                self.notify(
                    "Recording: arm a track (R) or select an instrument track to capture MIDI",
                );
            } else if self
                .project
                .tracks
                .iter()
                .any(|t| t.arm && t.kind == TrackKind::Audio)
                && !self.audio.duplex
            {
                self.notify("Audio recording needs an input device: Settings → Audio input");
            }
        }
        while let Ok(e) = self.ctrl.record.pop() {
            match e {
                crate::engine::RecEvent::CalibrationStart => {
                    self.calibration = Some(Vec::with_capacity(
                        crate::engine::latency::duration(self.ctrl.sample_rate) * 2,
                    ));
                    continue;
                }
                crate::engine::RecEvent::CalibrationEnd => {
                    self.finish_calibration();
                    continue;
                }
                _ => {}
            }
            if let Some(r) = self.rec.as_mut() {
                match e {
                    crate::engine::RecEvent::Note {
                        frame,
                        key,
                        velocity,
                    } => r.notes.push((frame, key, velocity)),
                    crate::engine::RecEvent::AudioStart { frame } => {
                        r.audio_start = Some(frame);
                        r.audio.clear();
                    }
                    _ => {}
                }
            }
        }
        if let Ok(chunk) = self.ctrl.input.read_chunk(self.ctrl.input.slots()) {
            let (a, b) = chunk.as_slices();
            if let Some(c) = self.calibration.as_mut() {
                c.extend_from_slice(a);
                c.extend_from_slice(b);
            } else if let Some(r) = self.rec.as_mut() {
                r.audio.extend_from_slice(a);
                r.audio.extend_from_slice(b);
            }
            chunk.commit_all();
        }
        if let Some(r) = self.rec.as_mut() {
            r.end = self.ctrl.position();
        }
        if self.rec.is_some() && !want {
            self.finish_recording();
        }

        // meters
        let decay = (-dt * 6.0).exp();
        let ids: Vec<u64> = self.project.tracks.iter().map(|t| t.id).collect();
        for id in ids {
            let p = self.ctrl.take_track_peak(id);
            let m = self.meters.entry(id).or_insert([0.0; 2]);
            for k in 0..2 {
                m[k] = p[k].max(m[k] * decay);
            }
        }
        let sh = &self.ctrl.shared;
        for k in 0..2 {
            self.master_meter[k] = sh.master.peak[k].take().max(self.master_meter[k] * decay);
            self.input_meter[k] = sh.input_peak[k].take().max(self.input_meter[k] * decay);
            for r in 0..2 {
                self.return_meters[r][k] = sh.returns[r].peak[k]
                    .take()
                    .max(self.return_meters[r][k] * decay);
            }
        }
        let master_db = lin_db(self.master_meter[0].max(self.master_meter[1]));
        self.vu.update(master_db, dt);

        // scope + spectrum
        if let Ok(chunk) = self.ctrl.tap.read_chunk(self.ctrl.tap.slots()) {
            for s in chunk.into_iter() {
                self.tap_ring.push((s[0] + s[1]) * 0.5);
                self.scope.push((s[0], s[1]));
            }
        }
        if self.scope.len() > 1024 {
            let cut = self.scope.len() - 1024;
            self.scope.drain(..cut);
        }
        if self.tap_ring.len() > SPECTRUM_FFT * 2 {
            let cut = self.tap_ring.len() - SPECTRUM_FFT;
            self.tap_ring.drain(..cut);
        }
        if self.tap_ring.len() >= SPECTRUM_FFT {
            if let Some(fft) = self.fft.as_mut() {
                let start = self.tap_ring.len() - SPECTRUM_FFT;
                let mut buf: Vec<Complex32> = self.tap_ring[start..]
                    .iter()
                    .enumerate()
                    .map(|(i, x)| {
                        let w = 0.5
                            - 0.5 * (std::f32::consts::TAU * i as f32 / SPECTRUM_FFT as f32).cos();
                        Complex32::new(x * w, 0.0)
                    })
                    .collect();
                if fft.forward(&mut buf).is_ok() {
                    let sr = self.ctrl.sample_rate as f32;
                    for (b, out) in self.spectrum.iter_mut().enumerate() {
                        let f = 20.0 * (1000.0f32).powf(b as f32 / (SPECTRUM_BINS - 1) as f32);
                        let bin = ((f / sr * SPECTRUM_FFT as f32) as usize)
                            .clamp(1, SPECTRUM_FFT / 2 - 1);
                        let mag = buf[bin].norm() / (SPECTRUM_FFT as f32 * 0.25);
                        let db = 20.0 * mag.max(1e-9).log10();
                        let v = ((db + 90.0) / 90.0).clamp(0.0, 1.0);
                        *out = if v > *out { v } else { *out * 0.9 + v * 0.1 };
                    }
                }
            }
        } else if !playing {
            for v in self.spectrum.iter_mut() {
                *v *= 0.9;
            }
        }
    }

    /// Round-trip latency to compensate recordings by, in frames, and whether
    /// it was measured (otherwise Soniclaw's bridge buffering is the estimate).
    pub(crate) fn record_latency_frames(&self) -> (u64, bool) {
        let sr = self.ctrl.sample_rate;
        match self.settings.record_latency_ms {
            Some(ms) => ((ms.max(0.0) as f64 / 1000.0 * sr).round() as u64, true),
            None => (self.audio.bridge_prefill as u64, false),
        }
    }

    /// Start a loopback latency calibration (needs an input device, transport stopped).
    pub(crate) fn start_calibration(&mut self) {
        if !self.audio.duplex {
            self.calibration_result = Some(Err("Choose an input device first.".into()));
            return;
        }
        self.ctrl.stop();
        self.calibration_result = None;
        self.ctrl.shared.calibrate.store(true, Relaxed);
    }

    fn finish_calibration(&mut self) {
        let Some(capture) = self.calibration.take() else {
            self.calibration_result = Some(Err(
                "Calibration needs an input device and a stopped transport.".into(),
            ));
            return;
        };
        let left: Vec<f32> = capture.chunks_exact(2).map(|f| f[0]).collect();
        let sr = self.ctrl.sample_rate;
        let result = crate::engine::latency::measure_latency(&left, sr).map(|frames| {
            let ms = frames as f64 / sr * 1000.0;
            self.settings.record_latency_ms = Some(ms as f32);
            self.settings.save();
            format!("Round trip: {ms:.2} ms ({frames} frames at {} Hz). Recordings are moved earlier by this much.", sr as u32)
        });
        self.notify(match &result {
            Ok(m) => m.clone(),
            Err(e) => format!("Calibration failed: {e}"),
        });
        self.calibration_result = Some(result);
    }

    fn finish_recording(&mut self) {
        let Some(r) = self.rec.take() else { return };
        let mut uncalibrated = false;
        let fpb = self.frames_per_beat();
        let bpb = self.project.beats_per_bar.max(1) as f32;
        let mut made = Vec::new();
        if let (Some(tid), false) = (r.midi_track, r.notes.is_empty()) {
            let mut open: [Option<(u64, u8)>; 128] = [None; 128];
            let mut notes: Vec<(u64, u64, u8, u8)> = Vec::new();
            for (f, k, v) in &r.notes {
                let k = (*k).min(127);
                if *v > 0 {
                    if let Some((s, vel)) = open[k as usize].take() {
                        notes.push((s, *f, k, vel));
                    }
                    open[k as usize] = Some((*f, *v));
                } else if let Some((s, vel)) = open[k as usize].take() {
                    notes.push((s, *f, k, vel));
                }
            }
            for (k, o) in open.iter().enumerate() {
                if let Some((s, vel)) = o {
                    notes.push((*s, r.end.max(*s + 1), k as u8, *vel));
                }
            }
            if !notes.is_empty() {
                let first = notes.iter().map(|n| n.0).min().unwrap_or(0) as f64 / fpb;
                let last = notes.iter().map(|n| n.1).max().unwrap_or(0) as f64 / fpb;
                let start = ((first as f32) / bpb).floor() * bpb;
                let end = ((last as f32) / bpb).ceil().max(start / bpb + 1.0) * bpb;
                let midi: Vec<MidiNote> = notes
                    .iter()
                    .map(|(s, e, k, v)| {
                        let sb = (*s as f64 / fpb) as f32 - start;
                        let eb = (*e as f64 / fpb) as f32 - start;
                        MidiNote {
                            key: *k,
                            start: sb.max(0.0),
                            len: (eb - sb).max(0.05),
                            velocity: *v as f32 / 127.0,
                        }
                    })
                    .collect();
                let id = self.project.id();
                if let Some(t) = self.project.track_mut(tid) {
                    let n = t.clips.len() + 1;
                    t.clips.push(Clip {
                        id,
                        start,
                        len: end - start,
                        name: format!("Take {n}"),
                        muted: false,
                        data: ClipData::Midi { notes: midi },
                    });
                    made.push(id);
                }
            }
        }
        if let (Some(tid), Some(start), false) = (r.audio_track, r.audio_start, r.audio.is_empty())
        {
            let dir = self.media_dir();
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let tname = self
                .project
                .track(tid)
                .map(|t| t.name.clone())
                .unwrap_or_default()
                .replace(['/', '\\', ' '], "-");
            let file = dir.join(format!("{tname}-take-{stamp}.wav"));
            let _ = std::fs::create_dir_all(&dir);
            match crate::render::write_wav(
                &file,
                self.ctrl.sample_rate as u32,
                &r.audio,
                crate::render::BitDepth::Float32,
            ) {
                Ok(()) => {
                    let source = match &self.path {
                        Some(_) => format!(
                            "Audio/{}",
                            file.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        ),
                        None => file.to_string_lossy().into_owned(),
                    };
                    let frames = r.audio.len() as u64 / 2;
                    self.pool.insert_recording(&source, r.audio);
                    // move the take earlier by the round trip so it lines up with
                    // what the player heard
                    let (latency, calibrated) = self.record_latency_frames();
                    let (clip_start, skip) = crate::engine::latency::place_take(start, latency);
                    let sr = self.ctrl.sample_rate;
                    let id = self.project.id();
                    if let Some(t) = self.project.track_mut(tid) {
                        let n = t.clips.len() + 1;
                        t.clips.push(Clip {
                            id,
                            start: (clip_start as f64 / fpb) as f32,
                            len: (frames.saturating_sub(skip).max(1) as f64 / fpb) as f32,
                            name: format!("Take {n}"),
                            muted: false,
                            data: ClipData::Audio {
                                source,
                                offset: skip as f64 / sr,
                                gain_db: 0.0,
                            },
                        });
                        made.push(id);
                    }
                    if !calibrated {
                        uncalibrated = true;
                    }
                }
                Err(e) => self.notify(format!("Could not write recording: {e}")),
            }
        }
        if !made.is_empty() {
            self.history.label("Record");
            self.selected = made.clone();
            self.editor_clip = made.first().copied();
            if uncalibrated {
                let (f, _) = self.record_latency_frames();
                self.notify(format!(
                    "Recorded. Timing used the estimated latency ({:.1} ms); calibrate in Audio & MIDI settings for sample-accurate takes",
                    f as f64 / self.ctrl.sample_rate * 1000.0
                ));
            } else {
                self.notify(format!(
                    "Recorded {} take{}",
                    made.len(),
                    if made.len() == 1 { "" } else { "s" }
                ));
            }
        }
        let lost = self.ctrl.shared.input_overruns.swap(0, Relaxed);
        if lost > 0 {
            self.notify(format!(
                "Recording lost {lost} input frames (the UI fell behind)"
            ));
        }
    }

    // ------------------------------------------------------------------
    // keyboard

    fn qwerty_note(key: Key) -> Option<i32> {
        Some(match key {
            Key::A => 0,
            Key::W => 1,
            Key::S => 2,
            Key::E => 3,
            Key::D => 4,
            Key::F => 5,
            Key::T => 6,
            Key::G => 7,
            Key::Y => 8,
            Key::H => 9,
            Key::U => 10,
            Key::J => 11,
            Key::K => 12,
            Key::O => 13,
            Key::L => 14,
            Key::P => 15,
            Key::Semicolon => 16,
            _ => return None,
        })
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.text_edit_focused() {
            return;
        }
        // a clicked button keeps keyboard focus, which would swallow Space and
        // the shortcuts: only text fields get to keep it
        if let Some(id) = ctx.memory(|m| m.focused()) {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }
        let events = ctx.input(|i| i.events.clone());
        for e in events {
            if let egui::Event::Key {
                key,
                pressed,
                repeat,
                modifiers,
                ..
            } = e
            {
                if repeat {
                    continue;
                }
                let cmd = modifiers.command;
                if self.qwerty && !cmd && !modifiers.alt {
                    if let Some(n) = Self::qwerty_note(key) {
                        let note = ((self.octave + 1) * 12 + n).clamp(0, 127) as u8;
                        if pressed {
                            self.audio.note_on(note, 100);
                            self.held_keys.push((key, note));
                        } else if let Some(i) = self.held_keys.iter().position(|(k, _)| *k == key) {
                            let (_, note) = self.held_keys.remove(i);
                            self.audio.note_off(note);
                        }
                        continue;
                    }
                    if pressed && key == Key::Z {
                        self.octave = (self.octave - 1).max(0);
                        continue;
                    }
                    if pressed && key == Key::X {
                        self.octave = (self.octave + 1).min(8);
                        continue;
                    }
                }
                if !pressed {
                    continue;
                }
                match (key, cmd, modifiers.shift) {
                    (Key::Space, false, _) => self.toggle_play(),
                    (Key::Enter, false, _) | (Key::Home, false, _) => self.locate(0.0),
                    (Key::Z, true, false) => self.undo(),
                    (Key::Z, true, true) | (Key::Y, true, _) => self.redo(),
                    (Key::S, true, true) => {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("Plektos project", &["plektos"])
                            .save_file()
                        {
                            self.save(Some(p));
                        }
                    }
                    (Key::S, true, false) => self.save(None),
                    (Key::O, true, _) => self.open_dialog(),
                    (Key::N, true, _) => self.new_project(),
                    (Key::D, true, _) => self.duplicate_selected(),
                    (Key::C, true, _) => self.copy_selected(),
                    (Key::V, true, _) => {
                        let b = self.view.snap(self.position_beats());
                        self.paste(self.selected_track, b);
                    }
                    (Key::E, true, _) => self.split_selected_at_playhead(),
                    (Key::A, true, _) => {
                        self.selected = self
                            .project
                            .tracks
                            .iter()
                            .flat_map(|t| t.clips.iter().map(|c| c.id))
                            .collect()
                    }
                    (Key::Delete | Key::Backspace, _, _) => {
                        let over_editor = self.tab == Tab::Editor
                            && ctx
                                .pointer_hover_pos()
                                .is_some_and(|p| self.lower_rect.contains(p));
                        if !over_editor {
                            self.delete_selected_clips();
                        }
                    }
                    (Key::R, false, _) if !self.qwerty => self.toggle_record(),
                    (Key::L, false, _) if !self.qwerty => {
                        self.project.loop_on = !self.project.loop_on
                    }
                    (Key::M, false, _) if !self.qwerty => {
                        let sel = self.selected.clone();
                        for id in sel {
                            if let Some(c) = self.project.clip_mut(id) {
                                c.muted = !c.muted;
                            }
                        }
                    }
                    (Key::Num1, false, _) => self.tool = TimelineTool::Pointer,
                    (Key::Num2, false, _) => self.tool = TimelineTool::Pencil,
                    (Key::Num3, false, _) => self.tool = TimelineTool::Scissors,
                    (Key::Tab, false, _) => {
                        self.tab = match self.tab {
                            Tab::Editor => Tab::Mixer,
                            Tab::Mixer => Tab::Device,
                            Tab::Device => Tab::Editor,
                        }
                    }
                    (Key::Plus | Key::Equals, false, _) => {
                        self.view.px_per_beat =
                            (self.view.px_per_beat * 1.25).min(TimelineView::MAX_ZOOM)
                    }
                    (Key::Minus, false, _) => {
                        self.view.px_per_beat =
                            (self.view.px_per_beat / 1.25).max(TimelineView::MIN_ZOOM)
                    }
                    _ => {}
                }
            }
        }
    }

    pub(crate) fn toggle_record(&mut self) {
        self.record_enabled = !self.record_enabled;
        if self.record_enabled && !self.ctrl.playing() {
            self.ctrl.play();
        }
    }

    pub(crate) fn undo(&mut self) {
        match self.history.undo(&mut self.project) {
            Some(l) => self.notify(format!("Undo {l}")),
            None => self.notify("Nothing to undo"),
        }
        self.fix_selection();
    }
    pub(crate) fn redo(&mut self) {
        match self.history.redo(&mut self.project) {
            Some(l) => self.notify(format!("Redo {l}")),
            None => self.notify("Nothing to redo"),
        }
        self.fix_selection();
    }
    fn fix_selection(&mut self) {
        let p = &self.project;
        self.selected.retain(|c| p.find_clip(*c).is_some());
        if self.editor_clip.is_some_and(|c| p.find_clip(c).is_none()) {
            self.editor_clip = None;
        }
        if self.selected_track.is_some_and(|t| p.track(t).is_none()) {
            self.selected_track = p.tracks.first().map(|t| t.id);
        }
        if let Some(DeviceTarget::Track(t)) = self.device {
            if p.track(t).is_none() {
                self.device = self.selected_track.map(DeviceTarget::Track);
            }
        }
    }

    pub(crate) fn restart_audio(&mut self) {
        let beat = self.position_beats();
        let choice = DeviceChoice {
            output: self.settings.output.clone(),
            input: self.settings.input.clone(),
            mono_input: self.settings.mono_input,
            sample_rate: self.settings.sample_rate,
        };
        let states = self.ctrl.snapshot_plugins(&self.project);
        self.ctrl = self.audio.start(choice, true);
        self.ctrl.plugins.seed(&states);
        self.pool.set_rate(self.audio.sample_rate);
        let missing = self.pool.load_all(&self.project.media());
        self.locate(beat);
        let st = self.audio.status.clone();
        self.notify(if missing.is_empty() {
            st
        } else {
            format!("{st} — missing: {}", missing.join("; "))
        });
    }

    // ------------------------------------------------------------------
    // panels

    fn menu_bar(&mut self, ui: &mut Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("New").clicked() {
                    self.new_project();
                }
                if ui.button("Open…").clicked() {
                    self.open_dialog();
                }
                ui.menu_button("Open recent", |ui| {
                    for r in self.settings.recent.clone() {
                        if ui.button(&r).clicked() {
                            if let Err(e) = self.open(Path::new(&r)) {
                                self.notify(e);
                            }
                        }
                    }
                    if ui.button("Demo song").clicked() {
                        self.load_demo();
                    }
                });
                ui.separator();
                if ui.button("Save").clicked() {
                    self.save(None);
                }
                if ui.button("Save as…").clicked() {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter("Plektos project", &["plektos"])
                        .save_file()
                    {
                        self.save(Some(p));
                    }
                }
                ui.separator();
                if ui.button("Import audio…").clicked() {
                    let b = self.position_beats();
                    self.import_audio(self.selected_track, b);
                }
                if ui.button("Export mix / stems…").clicked() {
                    self.show_export = true;
                }
                ui.separator();
                if ui.button("Audio & MIDI settings…").clicked() {
                    self.show_settings = true;
                }
            });
            ui.menu_button("Edit", |ui| {
                let u = self
                    .history
                    .undo_label()
                    .map(|l| format!("Undo {l}"))
                    .unwrap_or_else(|| "Undo".into());
                if ui
                    .add_enabled(self.history.can_undo(), egui::Button::new(u))
                    .clicked()
                {
                    self.undo();
                }
                let r = self
                    .history
                    .redo_label()
                    .map(|l| format!("Redo {l}"))
                    .unwrap_or_else(|| "Redo".into());
                if ui
                    .add_enabled(self.history.can_redo(), egui::Button::new(r))
                    .clicked()
                {
                    self.redo();
                }
                ui.separator();
                let has = !self.selected.is_empty();
                if ui.add_enabled(has, egui::Button::new("Copy")).clicked() {
                    self.copy_selected();
                }
                if ui
                    .add_enabled(
                        !self.clipboard.is_empty(),
                        egui::Button::new("Paste at playhead"),
                    )
                    .clicked()
                {
                    let b = self.view.snap(self.position_beats());
                    self.paste(self.selected_track, b);
                }
                if ui
                    .add_enabled(has, egui::Button::new("Duplicate"))
                    .clicked()
                {
                    self.duplicate_selected();
                }
                if ui
                    .add_enabled(has, egui::Button::new("Split at playhead"))
                    .clicked()
                {
                    self.split_selected_at_playhead();
                }
                if ui.add_enabled(has, egui::Button::new("Delete")).clicked() {
                    self.delete_selected_clips();
                }
                if ui.button("Select all clips").clicked() {
                    self.selected = self
                        .project
                        .tracks
                        .iter()
                        .flat_map(|t| t.clips.iter().map(|c| c.id))
                        .collect();
                }
            });
            ui.menu_button("Track", |ui| {
                if ui.button("Add synth track").clicked() {
                    self.add_track(TrackKind::Instrument, InstrumentKind::Synth);
                }
                if ui.button("Add drum track").clicked() {
                    self.add_track(TrackKind::Instrument, InstrumentKind::Drums);
                }
                if ui.button("Add sampler track").clicked() {
                    self.add_track(TrackKind::Instrument, InstrumentKind::Sampler);
                }
                if ui.button("Add audio track").clicked() {
                    self.add_track(TrackKind::Audio, InstrumentKind::None);
                }
                ui.separator();
                if let Some(id) = self.selected_track {
                    if ui.button("Duplicate track").clicked() {
                        self.duplicate_track(id);
                    }
                    if ui.button("Delete track").clicked() {
                        self.delete_track(id);
                    }
                }
            });
            ui.menu_button("Plug-ins", |ui| {
                if ui.button("Manage plug-ins…").clicked() {
                    self.show_plugins = true;
                }
                if ui
                    .add_enabled(!self.catalog.scanning(), egui::Button::new("Rescan"))
                    .clicked()
                {
                    self.catalog.start_scan(false);
                }
            });
            ui.menu_button("View", |ui| {
                for (t, name) in [
                    (Tab::Editor, "Editor"),
                    (Tab::Mixer, "Mixer"),
                    (Tab::Device, "Devices"),
                ] {
                    if ui.selectable_label(self.tab == t, name).clicked() {
                        self.tab = t;
                    }
                }
                ui.separator();
                ui.checkbox(&mut self.follow, "Follow playhead");
                ui.checkbox(&mut self.qwerty, "Computer keyboard plays notes");
                ui.separator();
                ui.label(RichText::new("Theme").weak());
                let mut changed = false;
                for p in ["slate", "graphite", "amber", "daylight"] {
                    changed |= ui
                        .radio_value(&mut self.settings.palette, p.to_string(), p)
                        .changed();
                }
                ui.separator();
                for s in ["skeuomorphic", "flat"] {
                    changed |= ui
                        .radio_value(&mut self.settings.skin, s.to_string(), s)
                        .changed();
                }
                if changed {
                    let t = self.settings.theme();
                    t.apply_to_egui(ui.ctx());
                    crug::set_theme(ui.ctx(), t);
                    self.settings.save();
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Keyboard shortcuts & about").clicked() {
                    self.show_about = true;
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let dirty = self.project != self.saved || self.plugins_dirty;
                let name = self
                    .path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("{} (unsaved)", self.project.name));
                ui.label(
                    RichText::new(format!("{}{}", name, if dirty { " •" } else { "" })).weak(),
                );
            });
        });
    }

    fn transport_row(&mut self, ui: &mut Ui) {
        let pal = crug::theme(ui.ctx()).palette;
        let beat = self.position_beats();
        let mut t = crug::Transport {
            playing: self.ctrl.playing(),
            recording: self.record_enabled,
            looping: self.project.loop_on,
            metronome: self.project.metronome,
            bpm: self.project.bpm,
            position: beat,
            beats_per_bar: self.project.beats_per_bar,
        };
        let before = t.clone();
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            let action = TransportBar::new(&mut t).show(ui);
            if t.playing != before.playing {
                if t.playing {
                    self.ctrl.play();
                } else {
                    self.ctrl.stop();
                }
            }
            if t.recording != before.recording {
                self.toggle_record();
            }
            self.project.loop_on = t.looping;
            self.project.metronome = t.metronome;
            if (t.bpm - before.bpm).abs() > 1e-4 {
                self.project.bpm = t.bpm.clamp(20.0, 300.0);
                self.locate(beat);
            }
            match action {
                Some(TransportAction::Rewind) => self.locate(0.0),
                Some(TransportAction::Stop) => {
                    if !before.playing {
                        self.locate(0.0);
                    }
                }
                Some(TransportAction::Forward) => self.locate(t.position),
                _ => {}
            }
            ui.add_space(10.0);
            ui.separator();
            // tools
            for (tool, icon, tip) in [
                (TimelineTool::Pointer, Icon::ArrowRight, "Select / move (1)"),
                (TimelineTool::Pencil, Icon::Pencil, "Draw clips (2)"),
                (TimelineTool::Scissors, Icon::Scissors, "Split clips (3)"),
            ] {
                let mut on = self.tool == tool;
                if ui
                    .add(
                        IconButton::toggle(&mut on, icon)
                            .diameter(30.0)
                            .tooltip(tip),
                    )
                    .clicked()
                {
                    self.tool = tool;
                }
            }
            ui.separator();
            ui.add(
                IconButton::new(Icon::Magnet)
                    .diameter(26.0)
                    .ghost()
                    .tooltip("Snap"),
            );
            let snaps: [(&str, f32); 7] = [
                ("Off", 0.0),
                ("1/16", 0.25),
                ("1/8", 0.5),
                ("1/4", 1.0),
                ("1/2", 2.0),
                ("Bar", self.project.beats_per_bar as f32),
                ("2 Bars", 2.0 * self.project.beats_per_bar as f32),
            ];
            let names: Vec<&str> = snaps.iter().map(|s| s.0).collect();
            let mut idx = snaps
                .iter()
                .position(|s| (s.1 - self.view.snap).abs() < 1e-4)
                .unwrap_or(3);
            if ui
                .add(Selector::new(&mut idx, &names).size(Vec2::new(96.0, 30.0)))
                .changed()
            {
                self.view.snap = snaps[idx].1;
            }
            ui.add(ToggleChip::new(&mut self.follow, "FOLLOW").size(Vec2::new(58.0, 26.0)));
            ui.add(
                ToggleChip::new(&mut self.qwerty, "QWERTY")
                    .accent(Accent::VIOLET)
                    .size(Vec2::new(62.0, 26.0)),
            )
            .on_hover_text(
                "Computer keyboard plays the selected instrument (A W S E D… ; Z/X octave)",
            );
            // right-hand block: pad, then lay out left to right
            let need = 186.0
                + if self.audio.duplex {
                    INPUT_SECTION_W
                } else {
                    0.0
                };
            ui.add_space((ui.available_width() - need).max(6.0));
            if self.audio.duplex {
                self.input_section(ui);
            }
            ui.add(caption_led(self.audio.live, self.audio.duplex));
            let l = lin_db(self.master_meter[0]);
            let r = lin_db(self.master_meter[1]);
            ui.vertical(|ui| {
                ui.add_space(6.0);
                ui.add(Meter::db(l, -60.0).horizontal().size(Vec2::new(150.0, 7.0)));
                ui.add(Meter::db(r, -60.0).horizontal().size(Vec2::new(150.0, 7.0)));
                let secs = self.ctrl.position() as f64 / self.ctrl.sample_rate;
                ui.label(
                    RichText::new(format!(
                        "{}   CPU {:>3.0}%",
                        clock(secs),
                        self.ctrl.shared.cpu.get() * 100.0
                    ))
                    .monospace()
                    .size(10.5)
                    .color(pal.text_dim),
                );
            });
        });
    }

    /// Input level, trim and clip indicator (shown when an input device is open).
    fn input_section(&mut self, ui: &mut Ui) {
        ui.separator();
        let sh = self.ctrl.shared.clone();
        let mut clipped = sh.input_clip.load(Relaxed);
        if ui
            .add(ToggleChip::new(&mut clipped, "CLIP").accent(Accent::RED).size(Vec2::new(40.0, 22.0)))
            .on_hover_text("Lights when the input reaches full scale at the converter. Lower the gain on your interface; click to reset.")
            .clicked()
        {
            sh.input_clip.store(false, Relaxed);
        }
        ui.add(
            Knob::new(&mut self.settings.input_trim_db, -24.0..=24.0)
                .diameter(26.0)
                .label("TRIM")
                .bipolar()
                .default_value(0.0)
                .accent(Accent::RED)
                .formatter(|v| format!("{v:+.1} dB")),
        )
        .on_hover_text("Input trim, applied before monitoring and recording");
        ui.vertical(|ui| {
            ui.add_space(6.0);
            for k in 0..2 {
                ui.add(
                    Meter::db(lin_db(self.input_meter[k]), -60.0)
                        .horizontal()
                        .size(Vec2::new(90.0, 7.0)),
                );
            }
            ui.label(RichText::new("INPUT").size(10.0).weak());
        });
    }

    fn status_bar(&mut self, ui: &mut Ui, dt: f32) {
        self.status_time += dt as f64;
        let notes: Vec<String> = self.ctrl.notes.drain(..).collect();
        if let Some(n) = notes.last() {
            self.notify(n.clone());
        }
        ui.horizontal(|ui| {
            let a = if self.status_time < 8.0 { 1.0 } else { 0.55 };
            ui.label(
                RichText::new(&self.status)
                    .size(11.0)
                    .color(crug::paint::alpha(ui.visuals().text_color(), a)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b = self.position_beats();
                ui.label(
                    RichText::new(format!(
                        "{}  ·  {:.1} BPM  ·  {}/4  ·  {} Hz",
                        bbt(b, self.project.beats_per_bar),
                        self.project.bpm,
                        self.project.beats_per_bar,
                        self.ctrl.sample_rate as u32
                    ))
                    .size(11.0)
                    .weak(),
                );
                if self.qwerty {
                    ui.label(
                        RichText::new(format!("QWERTY octave {}", self.octave))
                            .size(11.0)
                            .color(Accent::VIOLET),
                    );
                }
                if let Some(t) = &self.audio.telemetry {
                    let u = t.stream_errors.load(Relaxed)
                        + t.process_errors.load(Relaxed)
                        + t.input_underruns.load(Relaxed);
                    if u > 0 {
                        ui.label(
                            RichText::new(format!("{u} audio errors"))
                                .size(11.0)
                                .color(Accent::ORANGE),
                        );
                    }
                }
            });
        });
    }

    fn browser(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        crug::caption(ui, "INSTRUMENTS");
        for (name, kind, inst, icon) in [
            (
                "Poly Synth",
                TrackKind::Instrument,
                InstrumentKind::Synth,
                Icon::Keys,
            ),
            (
                "Drum Machine",
                TrackKind::Instrument,
                InstrumentKind::Drums,
                Icon::Drum,
            ),
            (
                "Sampler",
                TrackKind::Instrument,
                InstrumentKind::Sampler,
                Icon::Waveform,
            ),
            (
                "Audio Track",
                TrackKind::Audio,
                InstrumentKind::None,
                Icon::Waveform,
            ),
        ] {
            ui.horizontal(|ui| {
                crug::icons::paint_icon(
                    ui.painter(),
                    icon,
                    egui::Rect::from_min_size(
                        ui.cursor().min + Vec2::new(2.0, 3.0),
                        Vec2::splat(14.0),
                    ),
                    Accent::BLUE,
                );
                ui.add_space(20.0);
                if ui
                    .add(egui::Button::new(name).frame(false))
                    .on_hover_text("Add a track")
                    .clicked()
                {
                    self.add_track(kind, inst);
                }
            });
        }
        ui.add_space(10.0);
        crug::caption(ui, "SYNTH PRESETS");
        let target = self.selected_track.filter(|id| {
            self.project
                .track(*id)
                .is_some_and(|t| t.instrument.kind == InstrumentKind::Synth)
        });
        for (name, _) in crate::params::synth_presets() {
            if ui
                .add_enabled(target.is_some(), egui::Button::new(name).frame(false))
                .on_hover_text("Load onto the selected synth track")
                .clicked()
            {
                if let Some(t) = target.and_then(|id| self.project.track_mut(id)) {
                    t.instrument.params = crate::params::synth_preset(name);
                }
                self.history.label("Load preset");
            }
        }
        ui.add_space(10.0);
        crug::caption(ui, "AUDIO EFFECTS");
        let target = self.device;
        egui::ScrollArea::vertical()
            .id_salt("fxlist")
            .max_height((ui.available_height() - 300.0).max(80.0))
            .show(ui, |ui| {
                for k in FxKind::ALL {
                    if ui
                        .add_enabled(target.is_some(), egui::Button::new(k.name()).frame(false))
                        .on_hover_text("Insert on the track shown in Devices")
                        .clicked()
                    {
                        self.add_insert(k);
                    }
                }
            });
        ui.add_space(10.0);
        self.plugin_browser(ui);
        ui.add_space(10.0);
        crug::caption(ui, "FILES");
        if ui.add(egui::Button::new("Import audio…")).clicked() {
            let b = self.position_beats();
            self.import_audio(self.selected_track, b);
        }
    }

    pub(crate) fn add_insert(&mut self, k: FxKind) {
        let Some(target) = self.device else { return };
        let id = self.project.id();
        let ins = Insert::new(id, k);
        match target {
            DeviceTarget::Track(t) => {
                if let Some(t) = self.project.track_mut(t) {
                    t.inserts.push(ins);
                }
            }
            DeviceTarget::Return(r) => {
                if let Some(b) = self.project.returns.get_mut(r) {
                    b.fx.push(ins);
                }
            }
            DeviceTarget::Master => self.project.master.inserts.push(ins),
        }
        self.history.label("Add effect");
        self.tab = Tab::Device;
        self.device_view = 1;
    }

    fn lower(&mut self, ui: &mut Ui) {
        // keep the panel at its size even when the content is small
        ui.set_min_height(ui.available_height());
        self.lower_rect = ui.max_rect();
        ui.horizontal(|ui| {
            for (t, name) in [
                (Tab::Editor, "EDITOR"),
                (Tab::Mixer, "MIXER"),
                (Tab::Device, "DEVICES"),
            ] {
                let mut on = self.tab == t;
                if ui
                    .add(PillButton::toggle(name, &mut on).size(Vec2::new(86.0, 24.0)))
                    .clicked()
                {
                    self.tab = t;
                }
            }
        });
        ui.add_space(4.0);
        match self.tab {
            Tab::Editor => self.editor(ui),
            Tab::Mixer => self.mixer(ui),
            Tab::Device => self.devices(ui),
        }
    }
}

fn caption_led(live: bool, duplex: bool) -> impl egui::Widget {
    move |ui: &mut Ui| {
        ui.vertical(|ui| {
            ui.add_space(8.0);
            let c = if !live {
                Color32::from_gray(120)
            } else if duplex {
                Accent::RED
            } else {
                Accent::GREEN
            };
            ui.add(Led::new(if live { 1.0 } else { 0.3 }).color(c))
                .on_hover_text(if !live {
                    "Preview mode: no audio device"
                } else if duplex {
                    "Audio in + out"
                } else {
                    "Audio out"
                })
        })
        .inner
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        self.poll_engine(dt);
        self.shortcuts(&ctx);

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::top("transport")
            .frame(
                egui::Frame::new()
                    .fill(crug::theme(&ctx).palette.chassis)
                    .inner_margin(egui::Margin::symmetric(4, 6)),
            )
            .show(ui, |ui| self.transport_row(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui, dt));
        egui::Panel::left("browser")
            .resizable(true)
            .default_size(160.0)
            .min_size(130.0)
            .show(ui, |ui| self.browser(ui));
        egui::Panel::bottom("lower")
            .resizable(true)
            .default_size(450.0)
            .min_size(170.0)
            .show(ui, |ui| self.lower(ui));
        egui::CentralPanel::default().show(ui, |ui| self.arrangement(ui));

        self.dialogs(&ctx);
        self.plugin_manager(&ctx);
        if self.catalog.poll() {
            if let Some(s) = self.catalog.last_scan.clone() {
                self.notify(format!("Plug-in scan: {s}"));
            }
        }

        // engine sync: snapshot / processors when the structure changed, live controls always
        self.ctrl.sync(&self.project, &mut self.pool);
        self.plugins_dirty |= self.ctrl.plugins.take_edited();
        let pointer_down = ctx.input(|i| i.pointer.any_down());
        self.history.observe(&self.project, pointer_down);

        let dirty = self.project != self.saved || self.plugins_dirty;
        let title = format!(
            "{}{} — Plektos",
            self.path
                .as_ref()
                .and_then(|p| p.file_stem())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.project.name.clone()),
            if dirty { " •" } else { "" }
        );
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
        if let Some((path, frames)) = self.screenshot.as_mut() {
            if *frames == 0 {
                let path = path.clone();
                let ctx2 = ctx.clone();
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                    egui::ScreenshotCallback::new(move |img| {
                        if let Err(e) = save_png(&path, &img) {
                            eprintln!("screenshot: {e}");
                        }
                        ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                    }),
                ));
                self.screenshot = Some((String::new(), u32::MAX));
            } else if *frames != u32::MAX {
                *frames -= 1;
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.ctrl.stop();
        self.settings.save();
    }
}

fn save_png(path: &str, img: &Arc<egui::ColorImage>) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(file),
        img.resolution()[0] as u32,
        img.resolution()[1] as u32,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    let bytes: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
    w.write_image_data(&bytes).map_err(|e| e.to_string())
}

/// Run the desktop app.
pub fn run(opts: Options) -> Result<(), Box<dyn std::error::Error>> {
    let size = Settings::load().window.unwrap_or([1600.0, 980.0]);
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Plektos")
            .with_inner_size(size)
            .with_min_inner_size([1100.0, 700.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Plektos",
        native,
        Box::new(move |cc| Ok(Box::new(App::new(cc, opts)))),
    )?;
    Ok(())
}
