//! The device rack: the selected track's instrument, then its insert chain.
//! Return buses and the master show their chains here too.

use super::*;
use crate::params::{
    index_of, ParamSpec, DRUM_STRIDE, DRUM_VOICES, EQ_BANDS, EQ_SHAPES, EQ_STRIDE,
};
use crug::{
    CompressorCurve, EnvelopeEditor, EqBand, EqEditor, FilterKind, Keyboard, LfoDisplay, LfoShape,
    NoteEvent,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChainAction {
    Remove(usize),
    Left(usize),
    Right(usize),
}

const BAND_COLORS: [Color32; 4] = [Accent::ORANGE, Accent::GREEN, Accent::BLUE, Accent::PINK];

fn kind_of(shape: f32) -> FilterKind {
    match shape.round() as i32 {
        1 => FilterKind::LowShelf,
        2 => FilterKind::HighShelf,
        3 => FilterKind::LowCut,
        4 => FilterKind::HighCut,
        5 => FilterKind::Notch,
        _ => FilterKind::Bell,
    }
}
fn shape_of(k: FilterKind) -> f32 {
    match k {
        FilterKind::Bell => 0.0,
        FilterKind::LowShelf => 1.0,
        FilterKind::HighShelf => 2.0,
        FilterKind::LowCut => 3.0,
        FilterKind::HighCut => 4.0,
        FilterKind::Notch => 5.0,
    }
}

fn chain_of(project: &mut Project, target: DeviceTarget) -> Option<&mut Vec<Insert>> {
    match target {
        DeviceTarget::Track(id) => project.track_mut(id).map(|t| &mut t.inserts),
        DeviceTarget::Return(r) => project.returns.get_mut(r).map(|b| &mut b.fx),
        DeviceTarget::Master => Some(&mut project.master.inserts),
    }
}

impl App {
    fn chain_mut(&mut self, target: DeviceTarget) -> Option<&mut Vec<Insert>> {
        chain_of(&mut self.project, target)
    }

    pub(super) fn devices(&mut self, ui: &mut Ui) {
        let target = self.device.or(self.selected_track.map(DeviceTarget::Track));
        let Some(target) = target else {
            ui.label(RichText::new("Select a track.").weak());
            return;
        };
        let (title, accent) = match target {
            DeviceTarget::Track(id) => match self.project.track(id) {
                Some(t) => (t.name.clone(), color(t.color)),
                None => {
                    self.device = None;
                    return;
                }
            },
            DeviceTarget::Return(r) => (
                format!("Return {}", (b'A' + r as u8) as char),
                Accent::VIOLET,
            ),
            DeviceTarget::Master => ("Master".into(), Accent::ORANGE),
        };
        let is_inst = matches!(target, DeviceTarget::Track(id) if self.project.track(id).is_some_and(|t| t.kind == TrackKind::Instrument));
        let kb_h = if is_inst { 70.0 } else { 0.0 };
        let rack_h = ui.available_height() - kb_h;

        egui::ScrollArea::horizontal()
            .id_salt(("rack", format!("{target:?}")))
            .max_height(rack_h)
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(title.to_uppercase()).strong().color(accent));
                        if is_inst {
                            let n = match target {
                                DeviceTarget::Track(id) => {
                                    self.project.track(id).map_or(0, |t| t.inserts.len())
                                }
                                _ => 0,
                            };
                            let fx = format!("FX {n}");
                            ui.add(
                                Segmented::new(&mut self.device_view, &["INST", fx.as_str()])
                                    .height(22.0)
                                    .segment_width(46.0),
                            );
                        }
                        if let DeviceTarget::Track(id) = target {
                            if let Some(t) = self.project.track_mut(id) {
                                ui.add_space(4.0);
                                ui.add(
                                    Knob::new(&mut t.sends[0], 0.0..=1.0)
                                        .diameter(30.0)
                                        .label("SEND A")
                                        .accent(Accent::VIOLET)
                                        .formatter(|v| format!("{:.0}%", v * 100.0)),
                                );
                                ui.add(
                                    Knob::new(&mut t.sends[1], 0.0..=1.0)
                                        .diameter(30.0)
                                        .label("SEND B")
                                        .accent(Accent::VIOLET)
                                        .formatter(|v| format!("{:.0}%", v * 100.0)),
                                );
                            }
                        }
                    });
                    match target {
                        DeviceTarget::Track(id) if is_inst && self.device_view == 0 => {
                            self.instrument_panel(ui, id, accent)
                        }
                        _ => self.chain_panel(ui, target, accent),
                    }
                });
            });

        if is_inst {
            let (_, events) = Keyboard::new(36..=96)
                .key_width(((ui.available_width() - 8.0) / 36.0).clamp(12.0, 26.0))
                .height(kb_h - 6.0)
                .labels(true)
                .highlight_color(accent)
                .show(ui);
            for e in events {
                match e {
                    NoteEvent::On { note, velocity } => {
                        self.audio.note_on(note, (velocity * 127.0) as u8)
                    }
                    NoteEvent::Off { note } => self.audio.note_off(note),
                }
            }
        }
    }

    fn instrument_panel(&mut self, ui: &mut Ui, id: u64, accent: Color32) {
        let plugin = self
            .project
            .track(id)
            .filter(|t| t.instrument.kind == InstrumentKind::Plugin)
            .and_then(|t| t.instrument.plugin.clone());
        if let Some(r) = plugin {
            let key = crate::plugins::instrument_key(id);
            let filter = self.plugin_filters.entry(key.clone()).or_default();
            Module::new(r.name.to_uppercase())
                .id_salt(("plugin_inst", id))
                .show(ui, |ui| {
                    if super::plugins::plugin_panel(
                        ui,
                        &mut self.ctrl.plugins,
                        &key,
                        &r,
                        filter,
                        accent,
                    ) {
                        self.plugins_dirty = true;
                    }
                });
            return;
        }
        let Some(t) = self.project.track_mut(id) else {
            return;
        };
        let kind = t.instrument.kind;
        let specs = kind.specs();
        let mut changed = false;
        match kind {
            InstrumentKind::None | InstrumentKind::Plugin => {}
            InstrumentKind::Synth => {
                let p = &mut t.instrument.params;
                let ix = |id: &str| index_of(specs, id);
                Module::new("OSCILLATORS")
                    .id_salt(("osc", id))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("PRESET").size(10.0).weak());
                            egui::ComboBox::from_id_salt(("preset", id))
                                .selected_text("Load…")
                                .width(110.0)
                                .show_ui(ui, |ui| {
                                    for (name, _) in crate::params::synth_presets() {
                                        if ui.button(name).clicked() {
                                            *p = crate::params::synth_preset(name);
                                            changed = true;
                                        }
                                    }
                                });
                        });
                        changed |= param_grid(
                            ui,
                            specs,
                            p,
                            &[ix("osc1"), ix("osc2"), ix("osc2_semi"), ix("osc2_fine")],
                            accent,
                            40.0,
                        );
                        changed |= param_grid(
                            ui,
                            specs,
                            p,
                            &[ix("mix"), ix("sub"), ix("noise")],
                            accent,
                            40.0,
                        );
                    });
                Module::new("FILTER").id_salt(("flt", id)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        changed |= param_control(
                            ui,
                            &specs[ix("cutoff")],
                            &mut p[ix("cutoff")],
                            accent,
                            58.0,
                        )
                        .changed();
                        changed |=
                            param_control(ui, &specs[ix("reso")], &mut p[ix("reso")], accent, 44.0)
                                .changed();
                    });
                    changed |=
                        param_grid(ui, specs, p, &[ix("env_amt"), ix("keytrack")], accent, 38.0);
                });
                for (title, a, d, s, r) in [
                    ("AMP ENVELOPE", "amp_a", "amp_d", "amp_s", "amp_r"),
                    ("FILTER ENVELOPE", "flt_a", "flt_d", "flt_s", "flt_r"),
                ] {
                    Module::new(title).id_salt((title, id)).show(ui, |ui| {
                        let mut env = crug::Adsr {
                            attack: p[ix(a)],
                            decay: p[ix(d)],
                            sustain: p[ix(s)],
                            release: p[ix(r)],
                        };
                        if ui
                            .add(
                                EnvelopeEditor::new(&mut env)
                                    .max_time(3.0)
                                    .size(Vec2::new(210.0, 96.0))
                                    .accent(accent),
                            )
                            .changed()
                        {
                            p[ix(a)] = env.attack.max(0.001);
                            p[ix(d)] = env.decay.max(0.005);
                            p[ix(s)] = env.sustain;
                            p[ix(r)] = env.release.max(0.005);
                            changed = true;
                        }
                        changed |=
                            param_grid(ui, specs, p, &[ix(a), ix(d), ix(s), ix(r)], accent, 30.0);
                    });
                }
                Module::new("LFO · VOICE")
                    .id_salt(("lfo", id))
                    .show(ui, |ui| {
                        let phase = (ui.input(|i| i.time) as f32 * p[ix("lfo_rate")]).fract();
                        ui.add(
                            LfoDisplay::new(LfoShape::Sine, phase)
                                .size(Vec2::new(150.0, 50.0))
                                .accent(accent)
                                .amount(p[ix("vibrato")].max(p[ix("lfo_cutoff")]).max(0.15)),
                        );
                        changed |= param_grid(
                            ui,
                            specs,
                            p,
                            &[ix("lfo_rate"), ix("vibrato"), ix("lfo_cutoff")],
                            accent,
                            32.0,
                        );
                        changed |= param_grid(
                            ui,
                            specs,
                            p,
                            &[ix("glide"), ix("vel"), ix("level")],
                            accent,
                            32.0,
                        );
                    });
            }
            InstrumentKind::Drums => {
                let p = &mut t.instrument.params;
                Module::new("DRUM MACHINE")
                    .id_salt(("drums", id))
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            for (v, (name, _)) in DRUM_VOICES.iter().enumerate() {
                                ui.vertical(|ui| {
                                    ui.set_width(64.0);
                                    ui.label(
                                        RichText::new(name.to_uppercase()).size(10.5).strong(),
                                    );
                                    let b = v * DRUM_STRIDE;
                                    for k in 0..DRUM_STRIDE {
                                        let mut spec: ParamSpec = specs[b + k].clone();
                                        spec.name = ["Level", "Tune", "Decay", "Tone"][k].into();
                                        changed |=
                                            param_control(ui, &spec, &mut p[b + k], accent, 30.0)
                                                .changed();
                                    }
                                });
                            }
                            ui.separator();
                            ui.vertical(|ui| {
                                let n = specs.len();
                                changed |=
                                    param_control(ui, &specs[n - 2], &mut p[n - 2], accent, 44.0)
                                        .changed();
                                changed |=
                                    param_control(ui, &specs[n - 1], &mut p[n - 1], accent, 44.0)
                                        .changed();
                            });
                        });
                    });
            }
            InstrumentKind::Sampler => {
                let sample = t.instrument.sample.clone();
                let mut load = false;
                Module::new("SAMPLER")
                    .id_salt(("sampler", id))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui
                                .add(PillButton::new("LOAD SAMPLE…").size(Vec2::new(120.0, 26.0)))
                                .clicked()
                            {
                                load = true;
                            }
                            let name = sample
                                .as_deref()
                                .and_then(|s| Path::new(s).file_name())
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "No sample".into());
                            ui.label(RichText::new(name).weak());
                        });
                        if let Some(m) = sample.as_deref().and_then(|s| self.pool.get(s)) {
                            let step = (m.data.frames / 4000).max(1);
                            let mono: Vec<f32> = m
                                .data
                                .samples
                                .chunks_exact(2)
                                .step_by(step)
                                .map(|f| (f[0] + f[1]) * 0.5)
                                .collect();
                            ui.add(
                                WaveformView::new(&mono)
                                    .duration(m.seconds as f32)
                                    .size(Vec2::new(300.0, 90.0))
                                    .accent(accent),
                            );
                        }
                        let p = &mut t.instrument.params;
                        ui.horizontal(|ui| {
                            let mut root = p[0];
                            let r = ui.add(
                                Knob::new(&mut root, 0.0..=127.0)
                                    .diameter(40.0)
                                    .step(1.0)
                                    .label("ROOT")
                                    .accent(accent)
                                    .formatter(|v| crug::note_name(v.round() as i32)),
                            );
                            if r.changed() {
                                p[0] = root.round();
                                changed = true;
                            }
                            changed |=
                                param_control(ui, &specs[1], &mut p[1], accent, 40.0).changed();
                        });
                    });
                if load {
                    if let Some(f) = rfd::FileDialog::new()
                        .add_filter("WAV audio", &["wav", "wave"])
                        .pick_file()
                    {
                        let s = f.to_string_lossy().into_owned();
                        match self.pool.load(&s) {
                            Ok(_) => {
                                if let Some(t) = self.project.track_mut(id) {
                                    t.instrument.sample = Some(s);
                                }
                                changed = true;
                            }
                            Err(e) => self.notify(format!("{}: {e}", f.display())),
                        }
                    }
                }
            }
        }
        if changed {
            self.history.label("Instrument");
        }
    }

    fn chain_panel(&mut self, ui: &mut Ui, target: DeviceTarget, accent: Color32) {
        let sr = self.ctrl.sample_rate as f32;
        let spectrum = self.spectrum.clone();
        let mut action = None;
        let mut sel_band = self.sel_eq_band;
        let mut touched = false;
        let Some(chain) = chain_of(&mut self.project, target) else {
            return;
        };
        let n = chain.len();
        for (i, ins) in chain.iter_mut().enumerate() {
            let name = ins.name().to_uppercase();
            let mut enabled = ins.enabled;
            let was_enabled = enabled;
            Module::new(name)
                .id_salt(("fx", ins.id))
                .header(|ui| {
                    ui.add(
                        IconButton::toggle(&mut enabled, Icon::Power)
                            .diameter(20.0)
                            .accent(Accent::GREEN)
                            .tooltip("Bypass"),
                    );
                    if i > 0
                        && ui
                            .add(
                                IconButton::new(Icon::ChevronLeft)
                                    .diameter(18.0)
                                    .ghost()
                                    .tooltip("Move left"),
                            )
                            .clicked()
                    {
                        action = Some(ChainAction::Left(i));
                    }
                    if i + 1 < n
                        && ui
                            .add(
                                IconButton::new(Icon::ChevronRight)
                                    .diameter(18.0)
                                    .ghost()
                                    .tooltip("Move right"),
                            )
                            .clicked()
                    {
                        action = Some(ChainAction::Right(i));
                    }
                    if ui
                        .add(
                            IconButton::new(Icon::Close)
                                .diameter(18.0)
                                .ghost()
                                .tooltip("Remove"),
                        )
                        .clicked()
                    {
                        action = Some(ChainAction::Remove(i));
                    }
                })
                .show(ui, |ui| {
                    if !was_enabled {
                        ui.multiply_opacity(0.55);
                    }
                    match ins.plugin.as_ref().filter(|_| ins.kind == FxKind::Plugin) {
                        Some(r) => {
                            let key = crate::plugins::insert_key(ins.id);
                            let filter = self.plugin_filters.entry(key.clone()).or_default();
                            touched |= super::plugins::plugin_panel(
                                ui,
                                &mut self.ctrl.plugins,
                                &key,
                                r,
                                filter,
                                accent,
                            );
                        }
                        None => insert_body(ui, ins, accent, sr, &spectrum, &mut sel_band),
                    }
                });
            ins.enabled = enabled;
        }
        self.sel_eq_band = sel_band;
        self.plugins_dirty |= touched;
        ui.vertical(|ui| {
            ui.add_space(20.0);
            let r = ui.add(
                IconButton::new(Icon::Plus)
                    .diameter(34.0)
                    .tooltip("Add effect"),
            );
            egui::Popup::menu(&r).show(|ui| {
                for k in FxKind::ALL {
                    if ui.button(k.name()).clicked() {
                        self.device = Some(target);
                        self.add_insert(k);
                    }
                }
            });
            ui.label(RichText::new("ADD FX").size(10.0).weak());
        });
        if let Some(a) = action {
            if let Some(chain) = self.chain_mut(target) {
                match a {
                    ChainAction::Remove(i) => {
                        chain.remove(i);
                    }
                    ChainAction::Left(i) => chain.swap(i, i - 1),
                    ChainAction::Right(i) => chain.swap(i, i + 1),
                }
            }
            self.history.label("Edit effect chain");
        }
    }
}

fn insert_body(
    ui: &mut Ui,
    ins: &mut Insert,
    accent: Color32,
    sr: f32,
    spectrum: &[f32],
    sel_band: &mut usize,
) {
    let specs = ins.kind.specs();
    let p = &mut ins.params;
    match ins.kind {
        FxKind::Eq => {
            let mut bands: Vec<EqBand> = (0..EQ_BANDS)
                .map(|b| {
                    let o = b * EQ_STRIDE;
                    let mut e =
                        EqBand::new(kind_of(p[o]), p[o + 1], p[o + 2], p[o + 3], BAND_COLORS[b]);
                    e.enabled = p[o + 4] >= 0.5;
                    e
                })
                .collect();
            let before = bands.clone();
            ui.add(
                EqEditor::new(&mut bands)
                    .size(Vec2::new(380.0, 150.0))
                    .sample_rate(sr)
                    .spectrum(spectrum)
                    .accent(accent),
            );
            if bands != before {
                for (b, e) in bands.iter().enumerate() {
                    let o = b * EQ_STRIDE;
                    p[o] = shape_of(e.kind);
                    p[o + 1] = e.freq;
                    p[o + 2] = e.gain_db;
                    p[o + 3] = e.q;
                    p[o + 4] = if e.enabled { 1.0 } else { 0.0 };
                    if e != &before[b] {
                        *sel_band = b;
                    }
                }
            }
            ui.horizontal(|ui| {
                let b = (*sel_band).min(EQ_BANDS - 1);
                for (k, c) in BAND_COLORS.iter().enumerate().take(EQ_BANDS) {
                    let mut on = k == b;
                    if ui
                        .add(
                            ToggleChip::new(&mut on, format!("{}", k + 1))
                                .accent(*c)
                                .size(Vec2::new(22.0, 20.0)),
                        )
                        .clicked()
                    {
                        *sel_band = k;
                    }
                }
                let o = b * EQ_STRIDE;
                let mut shape = p[o].round() as usize;
                if ui
                    .add(
                        Selector::new(&mut shape, EQ_SHAPES)
                            .size(Vec2::new(110.0, 24.0))
                            .tint(BAND_COLORS[b])
                            .wrap(true),
                    )
                    .changed()
                {
                    p[o] = shape as f32;
                }
                ui.add(
                    Knob::new(&mut p[o + 1], 20.0..=20000.0)
                        .diameter(26.0)
                        .logarithmic()
                        .accent(BAND_COLORS[b])
                        .show_value(true)
                        .formatter(crug::format_hz),
                );
                ui.add(
                    Knob::new(&mut p[o + 2], -18.0..=18.0)
                        .diameter(26.0)
                        .bipolar()
                        .default_value(0.0)
                        .accent(BAND_COLORS[b])
                        .formatter(|v| format!("{v:+.1}")),
                );
                ui.add(
                    Knob::new(&mut p[o + 3], 0.1..=10.0)
                        .diameter(26.0)
                        .logarithmic()
                        .default_value(0.9)
                        .accent(BAND_COLORS[b])
                        .formatter(|v| format!("Q {v:.2}")),
                );
                let last = specs.len() - 1;
                ui.add(
                    Knob::new(&mut p[last], -18.0..=18.0)
                        .diameter(26.0)
                        .bipolar()
                        .default_value(0.0)
                        .label("OUT")
                        .accent(accent)
                        .formatter(|v| format!("{v:+.1}")),
                );
            });
        }
        FxKind::Compressor => {
            let (it, ir, ik) = (
                index_of(specs, "threshold_db"),
                index_of(specs, "ratio"),
                index_of(specs, "knee_db"),
            );
            ui.horizontal_top(|ui| {
                let mut th = p[it];
                let mut ra = p[ir];
                ui.add(
                    CompressorCurve::new(&mut th, &mut ra)
                        .knee(p[ik])
                        .size(Vec2::new(140.0, 140.0))
                        .accent(accent),
                );
                p[it] = th.clamp(-60.0, 0.0);
                p[ir] = ra.clamp(1.0, 30.0);
                let rest: Vec<usize> = (0..specs.len()).filter(|i| *i != it && *i != ir).collect();
                ui.vertical(|ui| {
                    ui.set_width(150.0);
                    param_grid(ui, specs, p, &[it, ir], accent, 34.0);
                    param_grid(ui, specs, p, &rest, accent, 30.0);
                });
            });
        }
        _ => {
            let all: Vec<usize> = (0..specs.len()).collect();
            ui.vertical(|ui| {
                ui.set_max_width(if specs.len() > 4 { 250.0 } else { 180.0 });
                param_grid(ui, specs, p, &all, accent, 38.0);
            });
        }
    }
}
