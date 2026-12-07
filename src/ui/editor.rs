//! The clip editor: piano roll + velocities for MIDI, a step grid for drum
//! clips, and a waveform view for audio clips.

use super::*;
use crate::params::DRUM_VOICES;
use crug::VelocityLane;

const DRUM_COLORS: [Color32; 8] = [
    Accent::ORANGE,
    Accent::BLUE,
    Accent::PINK,
    Accent::GREEN,
    Color32::from_rgb(80, 200, 240),
    Accent::VIOLET,
    Color32::from_rgb(240, 210, 80),
    Accent::RED,
];

impl App {
    pub(super) fn editor(&mut self, ui: &mut Ui) {
        let Some(id) = self
            .editor_clip
            .filter(|id| self.project.find_clip(*id).is_some())
        else {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Select a clip to edit it here.").weak());
                ui.label(RichText::new("Double-click an empty lane to create a MIDI clip; File → Import audio for WAV files.").weak().size(11.0));
            });
            return;
        };
        let Some((ti, ci)) = self.project.find_clip(id) else {
            return;
        };
        let track_color = color(self.project.tracks[ti].color);
        let is_drums = self.project.tracks[ti].is_drums();
        let playhead = self.position_beats() - self.project.tracks[ti].clips[ci].start;
        let bpb = self.project.beats_per_bar as f32;

        // header
        let track_name = self.project.tracks[ti].name.clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{track_name} ›")).weak());
            let c = &mut self.project.tracks[ti].clips[ci];
            ui.add(egui::TextEdit::singleline(&mut c.name).desired_width(140.0));
            ui.add(
                NumberBox::new(&mut c.start, 0.0..=4096.0)
                    .label("START")
                    .decimals(2)
                    .speed(0.05)
                    .width(110.0),
            );
            ui.add(
                NumberBox::new(&mut c.len, 0.25..=4096.0)
                    .label("LENGTH")
                    .decimals(2)
                    .speed(0.05)
                    .width(118.0),
            );
            ui.add(
                ToggleChip::new(&mut c.muted, "MUTE")
                    .accent(Accent::ORANGE)
                    .size(Vec2::new(52.0, 24.0)),
            );
            ui.separator();
            match &mut c.data {
                ClipData::Midi { notes } => {
                    let snaps: [(&str, f32); 5] = [
                        ("1/32", 0.125),
                        ("1/16", 0.25),
                        ("1/8", 0.5),
                        ("1/4", 1.0),
                        ("Off", 0.0),
                    ];
                    let names: Vec<&str> = snaps.iter().map(|s| s.0).collect();
                    let mut idx = snaps
                        .iter()
                        .position(|s| (s.1 - self.editor_snap).abs() < 1e-4)
                        .unwrap_or(1);
                    if ui
                        .add(
                            Selector::new(&mut idx, &names)
                                .size(Vec2::new(86.0, 26.0))
                                .caption("GRID"),
                        )
                        .changed()
                    {
                        self.editor_snap = snaps[idx].1;
                    }
                    if ui
                        .add(PillButton::new("QUANTIZE").size(Vec2::new(80.0, 24.0)))
                        .on_hover_text("Snap note starts to the grid")
                        .clicked()
                    {
                        let q = if self.editor_snap > 0.0 {
                            self.editor_snap
                        } else {
                            0.25
                        };
                        for n in notes.iter_mut() {
                            n.start = (n.start / q).round() * q;
                            n.len = ((n.len / q).round() * q).max(q);
                        }
                        self.history.label("Quantize");
                    }
                    for (label, d) in [("−OCT", -12i32), ("−1", -1), ("+1", 1), ("+OCT", 12)] {
                        if ui
                            .add(PillButton::new(label).size(Vec2::new(44.0, 24.0)))
                            .on_hover_text("Transpose")
                            .clicked()
                        {
                            for n in notes.iter_mut() {
                                n.key = (n.key as i32 + d).clamp(0, 127) as u8;
                            }
                            self.history.label("Transpose");
                        }
                    }
                    ui.label(
                        RichText::new(format!("{} notes", notes.len()))
                            .weak()
                            .size(11.0),
                    );
                    if is_drums {
                        ui.separator();
                        let mut idx = usize::from(self.drum_view_roll);
                        ui.add(Segmented::new(&mut idx, &["STEPS", "ROLL"]).height(24.0));
                        self.drum_view_roll = idx == 1;
                    }
                }
                ClipData::Audio {
                    gain_db, offset, ..
                } => {
                    ui.add(
                        Knob::new(gain_db, -24.0..=12.0)
                            .diameter(26.0)
                            .label("GAIN")
                            .default_value(0.0)
                            .accent(track_color)
                            .formatter(|v| format!("{v:+.1} dB")),
                    );
                    let mut off = *offset as f32;
                    if ui
                        .add(
                            NumberBox::new(&mut off, 0.0..=3600.0)
                                .label("OFFSET")
                                .unit("s")
                                .decimals(3)
                                .speed(0.01)
                                .width(124.0),
                        )
                        .changed()
                    {
                        *offset = off as f64;
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::Slider::new(&mut self.editor_zoom, 16.0..=200.0)
                        .show_value(false)
                        .logarithmic(true),
                )
                .on_hover_text("Editor zoom");
                ui.label(RichText::new("ZOOM").size(10.0).weak());
            });
        });
        ui.add_space(4.0);

        let avail = ui.available_size();
        let c = &mut self.project.tracks[ti].clips[ci];
        let len = c.len.max(0.25);
        match &mut c.data {
            ClipData::Midi { notes } if is_drums && !self.drum_view_roll => {
                let changed = drum_grid(ui, notes, len, bpb, playhead);
                if changed {
                    self.history.label("Edit steps");
                }
                ui.add_space(6.0);
                // audition pads
                ui.horizontal(|ui| {
                    let labels = ["KICK", "SNARE", "CLAP", "CH", "OH", "LO TOM", "HI TOM", "CRASH"];
                    let hits = DrumPads::new(8, 1).labels(&labels).colors(&DRUM_COLORS).pad_size(40.0).show(ui);
                    for (i, vel) in hits {
                        self.audio.note_on(DRUM_VOICES[i].1, (vel * 127.0) as u8);
                    }
                    ui.label(RichText::new("Click a step to toggle it, scroll for velocity; pads audition the kit.").weak().size(11.0));
                });
            }
            ClipData::Midi { notes } => {
                let mut roll: Vec<crug::Note> = notes
                    .iter()
                    .map(|n| crug::Note {
                        key: n.key,
                        start: n.start,
                        len: n.len,
                        velocity: n.velocity,
                    })
                    .collect();
                let before = roll.clone();
                let width = (len * self.editor_zoom + 50.0).max(avail.x - 10.0);
                let vel_h = 54.0;
                let roll_h = (avail.y - vel_h - 14.0).max(120.0);
                let row_h = if is_drums { 16.0 } else { 11.0 };
                egui::ScrollArea::horizontal()
                    .id_salt(("roll", id))
                    .show(ui, |ui| {
                        // per-clip id: each clip remembers its own pitch scroll and selection
                        ui.push_id(("clip", id), |ui| {
                            ui.vertical(|ui| {
                                ui.add(
                                    PianoRoll::new(&mut roll)
                                        .size(Vec2::new(width, roll_h))
                                        .beats(len)
                                        .beats_per_bar(bpb)
                                        .snap(self.editor_snap)
                                        .row_height(row_h)
                                        .playhead(playhead)
                                        .accent(track_color),
                                );
                                ui.add(
                                    VelocityLane::new(&mut roll)
                                        .size(Vec2::new(width, vel_h))
                                        .beats(len)
                                        .accent(track_color),
                                );
                            })
                        });
                    });
                if roll != before {
                    // audition a newly added or moved note
                    if let Some(n) = roll.iter().find(|n| !before.contains(n)) {
                        if roll.len() >= before.len() && ui.input(|i| i.pointer.any_pressed()) {
                            self.audio.note_on(n.key, (n.velocity * 127.0) as u8);
                            self.audio.note_off(n.key);
                        }
                    }
                    *notes = roll
                        .iter()
                        .map(|n| MidiNote {
                            key: n.key,
                            start: n.start,
                            len: n.len,
                            velocity: n.velocity,
                        })
                        .collect();
                    self.history.label("Edit notes");
                }
            }
            ClipData::Audio { source, offset, .. } => {
                let source = source.clone();
                let offset = *offset;
                match self.pool.get(&source).cloned() {
                    Some(m) => {
                        let spb = self.project.seconds_per_beat();
                        let sr = self.ctrl.sample_rate;
                        let s0 = (offset * sr) as usize;
                        let s1 = (s0 + (len as f64 * spb * sr) as usize).min(m.data.frames);
                        let mono: Vec<f32> = m.data.samples[s0.min(s1) * 2..s1 * 2]
                            .chunks_exact(2)
                            .map(|f| (f[0] + f[1]) * 0.5)
                            .collect();
                        let secs = (s1.saturating_sub(s0)) as f32 / sr as f32;
                        let ph = (playhead as f64 * spb) as f32;
                        ui.add(
                            WaveformView::new(&mono)
                                .duration(secs)
                                .playhead(ph.clamp(0.0, secs))
                                .size(Vec2::new(avail.x - 10.0, (avail.y - 30.0).max(100.0)))
                                .accent(track_color),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} · {:.2} s · {} ch · {} Hz",
                                source, m.seconds, m.channels, m.original_rate
                            ))
                            .weak()
                            .size(11.0),
                        );
                    }
                    None => {
                        let err = self
                            .pool
                            .error(&source)
                            .cloned()
                            .unwrap_or_else(|| "not loaded".into());
                        ui.label(RichText::new(format!("{source}: {err}")).color(Accent::ORANGE));
                    }
                }
            }
        }
    }
}

/// Drum step grid over a clip: rows are the kit voices, 16th-note steps.
fn drum_grid(ui: &mut Ui, notes: &mut Vec<MidiNote>, len: f32, bpb: f32, playhead: f32) -> bool {
    let step = 0.25;
    let steps = ((len / step).round() as usize).clamp(1, 128);
    let mut rows: Vec<Vec<f32>> = vec![vec![0.0; steps]; DRUM_VOICES.len()];
    let on_grid = |n: &MidiNote| ((n.start / step) - (n.start / step).round()).abs() < 1e-3;
    for n in notes.iter() {
        if let Some(r) = DRUM_VOICES.iter().position(|v| v.1 == n.key) {
            let s = (n.start / step).round() as usize;
            if on_grid(n) && s < steps {
                rows[r][s] = n.velocity.max(0.05);
            }
        }
    }
    let before = rows.clone();
    let labels: Vec<&str> = DRUM_VOICES.iter().map(|v| v.0).collect();
    let avail = ui.available_width() - 120.0;
    let cell = (avail / steps as f32 - 4.0).clamp(10.0, 30.0);
    let ph = (playhead / step).floor();
    egui::ScrollArea::horizontal()
        .id_salt("drumgrid")
        .show(ui, |ui| {
            let mut seq = StepSequencer::new(&mut rows)
                .labels(&labels)
                .colors(&DRUM_COLORS)
                .cell_size(Vec2::new(cell, 18.0))
                .group(4);
            let _ = bpb;
            if ph >= 0.0 && (ph as usize) < steps {
                seq = seq.playhead(ph as usize);
            }
            ui.add(seq);
        });
    if rows == before {
        return false;
    }
    // rebuild the grid notes, keep anything off the grid or outside the kit
    notes.retain(|n| {
        !(DRUM_VOICES.iter().any(|v| v.1 == n.key)
            && on_grid(n)
            && ((n.start / step).round() as usize) < steps)
    });
    for (r, row) in rows.iter().enumerate() {
        for (s, v) in row.iter().enumerate() {
            if *v > 0.0 {
                notes.push(MidiNote {
                    key: DRUM_VOICES[r].1,
                    start: s as f32 * step,
                    len: step,
                    velocity: v.clamp(0.05, 1.0),
                });
            }
        }
    }
    notes.sort_by(|a, b| a.start.total_cmp(&b.start));
    true
}
