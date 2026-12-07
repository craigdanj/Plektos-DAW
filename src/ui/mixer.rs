//! The mixer: a crug channel strip per track, the two return buses and the
//! master section with metering.

use super::*;
use crug::{Channel, ChannelStrip, CorrelationMeter, Goniometer, LevelFader, VuMeter};

impl App {
    pub(super) fn mixer(&mut self, ui: &mut Ui) {
        let h = ui.available_height();
        // strip chrome (sends, pan, latches, name, FX button) is ~310 pt
        let fader_h = (h - 282.0).clamp(80.0, 380.0);
        egui::ScrollArea::both()
            .id_salt("mixer")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let mut select = None;
                    for t in self.project.tracks.iter_mut() {
                        let m = self.meters.get(&t.id).copied().unwrap_or([0.0; 2]);
                        let mut ch = Channel {
                            name: t.name.clone(),
                            color: color(t.color),
                            gain_db: t.volume_db,
                            pan: t.pan,
                            mute: t.mute,
                            solo: t.solo,
                            arm: t.arm,
                            levels_db: [lin_db(m[0]), lin_db(m[1])],
                            sends: t.sends.to_vec(),
                        };
                        ui.vertical(|ui| {
                            let r = ChannelStrip::new(&mut ch)
                                .fader_height(fader_h)
                                .inline_sends(true)
                                .show(ui);
                            if r.clicked() {
                                select = Some(t.id);
                            }
                            let n = t.inserts.len();
                            let label = if n == 0 {
                                "FX".to_string()
                            } else {
                                format!("FX · {n}")
                            };
                            let sel = self.device == Some(DeviceTarget::Track(t.id))
                                && self.tab == Tab::Device;
                            let mut on = sel;
                            if ui
                                .add(
                                    PillButton::toggle(label, &mut on).size(Vec2::new(106.0, 22.0)),
                                )
                                .clicked()
                            {
                                select = Some(t.id);
                                self.device = Some(DeviceTarget::Track(t.id));
                                self.tab = Tab::Device;
                            }
                        });
                        t.volume_db = ch.gain_db;
                        t.pan = ch.pan;
                        t.mute = ch.mute;
                        t.solo = ch.solo;
                        t.arm = ch.arm;
                        if ch.sends.len() >= 2 {
                            t.sends = [ch.sends[0], ch.sends[1]];
                        }
                    }
                    if let Some(id) = select {
                        self.select_track(id);
                    }
                    ui.separator();

                    // returns
                    for r in 0..self.project.returns.len().min(2) {
                        let m = self.return_meters[r];
                        let bus = &mut self.project.returns[r];
                        let mut ch = Channel {
                            name: format!("{} · {}", (b'A' + r as u8) as char, bus.name),
                            color: Accent::VIOLET,
                            gain_db: bus.volume_db,
                            pan: 0.0,
                            mute: bus.mute,
                            solo: false,
                            arm: false,
                            levels_db: [lin_db(m[0]), lin_db(m[1])],
                            sends: Vec::new(),
                        };
                        ui.vertical(|ui| {
                            ChannelStrip::new(&mut ch)
                                .fader_height(fader_h + 62.0)
                                .show(ui);
                            let mut on = self.device == Some(DeviceTarget::Return(r))
                                && self.tab == Tab::Device;
                            if ui
                                .add(
                                    PillButton::toggle(format!("FX · {}", bus.fx.len()), &mut on)
                                        .size(Vec2::new(106.0, 22.0)),
                                )
                                .clicked()
                            {
                                self.device = Some(DeviceTarget::Return(r));
                                self.tab = Tab::Device;
                            }
                        });
                        let bus = &mut self.project.returns[r];
                        bus.volume_db = ch.gain_db;
                        bus.mute = ch.mute;
                    }
                    ui.separator();

                    // master
                    Module::new("MASTER").show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.vertical(|ui| {
                                let (l, r) =
                                    (lin_db(self.master_meter[0]), lin_db(self.master_meter[1]));
                                ui.add(
                                    LevelFader::new(
                                        &mut self.project.master.volume_db,
                                        -60.0..=6.0,
                                    )
                                    .levels(l, r)
                                    .height(fader_h + 84.0)
                                    .marks(&[6.0, 0.0, -6.0, -12.0, -24.0, -36.0, -60.0])
                                    .colors([
                                        (0.0, Accent::GREEN),
                                        (0.85, Color32::from_rgb(240, 210, 80)),
                                        (1.0, Accent::RED),
                                    ]),
                                );
                                let mut on = self.device == Some(DeviceTarget::Master)
                                    && self.tab == Tab::Device;
                                if ui
                                    .add(
                                        PillButton::toggle(
                                            format!("FX · {}", self.project.master.inserts.len()),
                                            &mut on,
                                        )
                                        .size(Vec2::new(96.0, 22.0)),
                                    )
                                    .clicked()
                                {
                                    self.device = Some(DeviceTarget::Master);
                                    self.tab = Tab::Device;
                                }
                            });
                            ui.vertical(|ui| {
                                ui.add(
                                    VuMeter::new(self.vu.value_db).size(Vec2::new(180.0, 100.0)),
                                );
                                ui.horizontal(|ui| {
                                    ui.add(Goniometer::new(&self.scope).size(116.0));
                                    ui.vertical(|ui| {
                                        let corr = correlation(&self.scope);
                                        ui.add(CorrelationMeter::new(corr));
                                        let peak =
                                            lin_db(self.master_meter[0].max(self.master_meter[1]));
                                        ui.label(
                                            RichText::new(format!(
                                                "PEAK {:>6.1} dB",
                                                peak.max(-99.0)
                                            ))
                                            .monospace()
                                            .size(11.0)
                                            .color(
                                                if peak > -0.1 {
                                                    Accent::RED
                                                } else {
                                                    crug::theme(ui.ctx()).palette.text_dim
                                                },
                                            ),
                                        );
                                    });
                                });
                            });
                            ui.add(
                                Analyzer::new()
                                    .spectrum(&self.spectrum)
                                    .size(Vec2::new(230.0, 220.0))
                                    .title("SPECTRUM"),
                            );
                        });
                    });
                });
            });
    }
}

fn correlation(s: &[(f32, f32)]) -> f32 {
    let (mut lr, mut ll, mut rr) = (0.0f32, 0.0f32, 0.0f32);
    for (l, r) in s {
        lr += l * r;
        ll += l * l;
        rr += r * r;
    }
    if ll * rr <= 1e-12 {
        0.0
    } else {
        (lr / (ll * rr).sqrt()).clamp(-1.0, 1.0)
    }
}
