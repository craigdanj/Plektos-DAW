//! Audio & MIDI settings, export, and the about / shortcuts window.

use super::*;
use crate::render::BitDepth;
use std::sync::atomic::AtomicU32;
use std::sync::Mutex;

pub struct DeviceLists {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
    pub midi: Vec<String>,
}

impl DeviceLists {
    fn scan() -> Self {
        Self {
            outputs: Audio::output_devices(),
            inputs: Audio::input_devices(),
            midi: Audio::midi_ports(),
        }
    }
}

pub struct ExportJob {
    progress: Arc<AtomicU32>,
    result: Arc<Mutex<Option<Result<String, String>>>>,
}

pub struct ExportState {
    pub depth: usize,
    pub rate: u32,
    pub loop_only: bool,
    pub stems: bool,
    pub job: Option<ExportJob>,
}

impl Default for ExportState {
    fn default() -> Self {
        Self {
            depth: 1,
            rate: 48_000,
            loop_only: false,
            stems: false,
            job: None,
        }
    }
}

const RATES: [u32; 3] = [44_100, 48_000, 96_000];

impl App {
    pub(super) fn dialogs(&mut self, ctx: &egui::Context) {
        if self.show_settings {
            if self.pending_devices.is_none() {
                self.pending_devices = Some(DeviceLists::scan());
            }
            let mut open = true;
            let mut apply = false;
            let mut calibrate = false;
            let mut midi_change = None;
            egui::Window::new("Audio & MIDI").open(&mut open).resizable(false).collapsible(false).show(ctx, |ui| {
                let lists = self.pending_devices.as_ref().map_or((Vec::new(), Vec::new(), Vec::new()), |l| (l.outputs.clone(), l.inputs.clone(), l.midi.clone()));
                ui.label(RichText::new(&self.audio.status).weak());
                ui.add_space(6.0);
                egui::Grid::new("audio_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Output");
                    egui::ComboBox::from_id_salt("out").width(280.0).selected_text(self.settings.output.clone().unwrap_or_else(|| "System default".into())).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.settings.output, None, "System default");
                        for d in &lists.0 {
                            ui.selectable_value(&mut self.settings.output, Some(d.clone()), d);
                        }
                    });
                    ui.end_row();
                    ui.label("Input");
                    egui::ComboBox::from_id_salt("in").width(280.0).selected_text(self.settings.input.clone().unwrap_or_else(|| "None (playback only)".into())).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.settings.input, None, "None (playback only)");
                        for d in &lists.1 {
                            ui.selectable_value(&mut self.settings.input, Some(d.clone()), d);
                        }
                    });
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut self.settings.mono_input, "Mono input (channel 1 on both sides)");
                    ui.end_row();
                    ui.label("Sample rate");
                    egui::ComboBox::from_id_salt("rate").selected_text(format!("{} Hz", self.settings.sample_rate)).show_ui(ui, |ui| {
                        for r in RATES {
                            ui.selectable_value(&mut self.settings.sample_rate, r, format!("{r} Hz"));
                        }
                    });
                    ui.end_row();
                    ui.label("MIDI input");
                    let cur = self.audio.midi_port.clone();
                    egui::ComboBox::from_id_salt("midi").width(280.0).selected_text(cur.clone().unwrap_or_else(|| "None".into())).show_ui(ui, |ui| {
                        if ui.selectable_label(cur.is_none(), "None").clicked() {
                            midi_change = Some(None);
                        }
                        for m in &lists.2 {
                            if ui.selectable_label(cur.as_ref() == Some(m), m).clicked() {
                                midi_change = Some(Some(m.clone()));
                            }
                        }
                    });
                    ui.end_row();
                });
                ui.add_space(8.0);
                ui.label(RichText::new("Input devices enable audio recording on armed audio tracks. Use headphones when monitoring a microphone.").weak().size(11.0));
                ui.horizontal(|ui| {
                    if ui.button("Rescan devices").clicked() {
                        self.pending_devices = Some(DeviceLists::scan());
                    }
                    if ui.button("Apply").clicked() {
                        apply = true;
                    }
                });
                ui.add_space(8.0);
                ui.separator();
                ui.label(RichText::new("Recording latency").strong());
                let sr = self.ctrl.sample_rate;
                let (frames, calibrated) = self.record_latency_frames();
                let ms = frames as f64 / sr * 1000.0;
                ui.label(if calibrated {
                    format!("Takes are moved {ms:.2} ms earlier (measured).")
                } else {
                    format!("Takes are moved {ms:.2} ms earlier — an estimate covering software buffering only. Calibrate to include the interface's own latency.")
                });
                let running = self.calibration.is_some() || self.ctrl.shared.calibrate.load(Relaxed);
                ui.horizontal(|ui| {
                    let mut v = self.settings.record_latency_ms.unwrap_or(ms as f32);
                    if ui.add(NumberBox::new(&mut v, 0.0..=500.0).label("OFFSET").unit("ms").decimals(2).speed(0.05).width(140.0)).on_hover_text("Fine-tune by hand").changed() {
                        self.settings.record_latency_ms = Some(v);
                        self.settings.save();
                    }
                    if ui.add_enabled(self.audio.duplex && !running, egui::Button::new(if running { "Measuring…" } else { "Calibrate" })).clicked() {
                        calibrate = true;
                    }
                    if calibrated && ui.button("Use estimate").clicked() {
                        self.settings.record_latency_ms = None;
                        self.settings.save();
                    }
                });
                ui.label(
                    RichText::new("To calibrate, connect an output to an input with a cable (or hold the mic near a speaker at a low volume). Cadence plays six short clicks and measures how long they take to come back.")
                        .weak()
                        .size(11.0),
                );
                if running {
                    ui.ctx().request_repaint();
                }
                match &self.calibration_result {
                    Some(Ok(m)) => {
                        ui.label(RichText::new(m).color(Accent::GREEN));
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).color(Accent::ORANGE));
                    }
                    None => {}
                }
            });
            if calibrate {
                self.start_calibration();
            }
            if let Some(m) = midi_change {
                match self.audio.connect_midi(m.clone()) {
                    Ok(()) => {
                        self.settings.midi = m;
                        self.settings.save();
                    }
                    Err(e) => self.notify(e),
                }
            }
            if apply {
                self.settings.save();
                self.restart_audio();
            }
            if !open {
                self.show_settings = false;
                self.pending_devices = None;
            }
        }

        if self.show_export {
            let mut open = true;
            let mut start = false;
            egui::Window::new("Export")
                .open(&mut open)
                .resizable(false)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Format");
                        ui.add(
                            Segmented::new(
                                &mut self.export.depth,
                                &["16-bit", "24-bit", "32-bit float"],
                            )
                            .height(24.0),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Sample rate");
                        for r in RATES {
                            ui.radio_value(
                                &mut self.export.rate,
                                r,
                                format!("{} kHz", r as f32 / 1000.0),
                            );
                        }
                    });
                    ui.checkbox(&mut self.export.loop_only, "Loop range only");
                    ui.checkbox(&mut self.export.stems, "Stems: one file per track");
                    let (a, b) = self.export_range();
                    ui.label(
                        RichText::new(format!(
                            "Bars {:.0}–{:.0} plus a 2.5 s tail",
                            a / self.project.beats_per_bar as f32 + 1.0,
                            b / self.project.beats_per_bar as f32 + 1.0
                        ))
                        .weak(),
                    );
                    ui.add_space(6.0);
                    match &self.export.job {
                        Some(job) => {
                            let p = f32::from_bits(job.progress.load(Relaxed));
                            ui.add(egui::ProgressBar::new(p).show_percentage());
                            let done = job.result.lock().ok().and_then(|mut r| r.take());
                            if let Some(r) = done {
                                self.export.job = None;
                                match r {
                                    Ok(m) => self.notify(m),
                                    Err(e) => self.notify(format!("Export failed: {e}")),
                                }
                            }
                            ui.ctx().request_repaint();
                        }
                        None => {
                            if ui
                                .button(if self.export.stems {
                                    "Export stems…"
                                } else {
                                    "Export mix…"
                                })
                                .clicked()
                            {
                                start = true;
                            }
                        }
                    }
                });
            if start {
                self.start_export();
            }
            if !open && self.export.job.is_none() {
                self.show_export = false;
            }
        }

        if self.show_about {
            let mut open = true;
            egui::Window::new("Cadence")
                .open(&mut open)
                .resizable(false)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(
                            "A native DAW built on Soniclaw (audio) and crug (interface).",
                        )
                        .strong(),
                    );
                    ui.add_space(6.0);
                    egui::Grid::new("keys")
                        .num_columns(2)
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            for (k, v) in [
                                ("Space", "Play / stop"),
                                ("Enter / Home", "Return to start"),
                                ("R", "Record"),
                                ("L", "Loop on/off"),
                                ("1 · 2 · 3", "Pointer · pencil · scissors"),
                                ("Ctrl/⌘ Z, ⇧Z / Y", "Undo, redo"),
                                ("Ctrl/⌘ C · V · D", "Copy · paste at playhead · duplicate"),
                                ("Ctrl/⌘ E", "Split selected clips at the playhead"),
                                ("Delete", "Delete selected clips"),
                                ("M", "Mute selected clips"),
                                ("Ctrl/⌘ S · O · N", "Save · open · new"),
                                ("Ctrl/⌘ + wheel", "Zoom the timeline (also + / −)"),
                                ("Shift + wheel", "Scroll the timeline"),
                                ("Alt-drag clip", "Duplicate while moving"),
                                ("Alt-click clip", "Split"),
                                ("Double-click lane", "New MIDI clip (or import audio)"),
                                ("Tab", "Editor → Mixer → Devices"),
                                ("QWERTY toggle", "A W S E D… play notes, Z/X octave"),
                            ] {
                                ui.label(RichText::new(k).monospace());
                                ui.label(v);
                                ui.end_row();
                            }
                        });
                });
            if !open {
                self.show_about = false;
            }
        }
    }

    fn export_range(&self) -> (f32, f32) {
        if self.export.loop_only {
            self.project.loop_range
        } else {
            (
                0.0,
                self.project
                    .song_end()
                    .max(self.project.beats_per_bar as f32),
            )
        }
    }

    fn start_export(&mut self) {
        let depth = [BitDepth::Int16, BitDepth::Int24, BitDepth::Float32][self.export.depth.min(2)];
        let rate = self.export.rate;
        let (start, end) = self.export_range();
        let mut project = self.project.clone();
        // the bounce loads its own copies of the plug-ins, with their current state
        project.plugin_states = self.ctrl.snapshot_plugins(&self.project);
        let base = self.pool.base.clone();
        let progress = Arc::new(AtomicU32::new(0));
        let result = Arc::new(Mutex::new(None));
        let (p2, r2) = (progress.clone(), result.clone());
        if self.export.stems {
            let Some(dir) = rfd::FileDialog::new()
                .set_title("Folder for stems")
                .pick_folder()
            else {
                return;
            };
            std::thread::spawn(move || {
                let out = crate::render::render_stems(&project, base, rate, start, end, 2.5, |f| {
                    p2.store(f.to_bits(), Relaxed)
                })
                .and_then(|stems| {
                    let n = stems.len();
                    for (i, (name, audio)) in stems.iter().enumerate() {
                        let safe: String = name
                            .chars()
                            .map(|c| {
                                if c.is_alphanumeric() || c == '-' || c == ' ' {
                                    c
                                } else {
                                    '_'
                                }
                            })
                            .collect();
                        crate::render::write_wav(
                            &dir.join(format!("{:02} {safe}.wav", i + 1)),
                            rate,
                            audio,
                            depth,
                        )?;
                    }
                    Ok(format!("Exported {n} stems to {}", dir.display()))
                });
                if let Ok(mut r) = r2.lock() {
                    *r = Some(out);
                }
            });
        } else {
            let Some(path) = rfd::FileDialog::new()
                .add_filter("WAV audio", &["wav"])
                .set_file_name(format!("{}.wav", project.name))
                .save_file()
            else {
                return;
            };
            std::thread::spawn(move || {
                let out = crate::render::render(&project, base, rate, start, end, 2.5, |f| {
                    p2.store(f.to_bits(), Relaxed)
                })
                .and_then(|audio| {
                    crate::render::write_wav(&path, rate, &audio, depth)?;
                    Ok(format!(
                        "Exported {} (peak {:.1} dBFS)",
                        path.display(),
                        crate::render::peak_db(&audio)
                    ))
                });
                if let Ok(mut r) = r2.lock() {
                    *r = Some(out);
                }
            });
        }
        self.export.job = Some(ExportJob { progress, result });
    }
}
