//! CLAP/VST3 plug-ins in the interface: the browser list, the plug-in manager
//! window and the device panel for a loaded plug-in.

use super::*;
use crate::plugins::{self, Host, PluginRef};
use crug::{Param, ParamEdit, ParameterList};

impl App {
    /// Browser section: scanned plug-ins, each offered as an instrument or an effect.
    pub(super) fn plugin_browser(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            crug::caption(ui, "PLUG-INS");
            if ui
                .add(
                    IconButton::new(Icon::Gear)
                        .diameter(18.0)
                        .ghost()
                        .tooltip("Plug-in folders and scanning"),
                )
                .clicked()
            {
                self.show_plugins = true;
            }
        });
        if let Some((done, total, name)) = &self.catalog.progress {
            ui.label(
                RichText::new(format!("Scanning {}/{} {name}", done + 1, total.max(&1)))
                    .size(10.0)
                    .weak(),
            );
        }
        let list = self.catalog.plugins();
        if list.is_empty() && !self.catalog.scanning() {
            if ui
                .add(egui::Button::new("Scan for plug-ins").small())
                .on_hover_text("Look for CLAP and VST3 plug-ins in the standard folders")
                .clicked()
            {
                self.catalog.start_scan(false);
            }
            return;
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.plugin_search)
                .hint_text("Search")
                .desired_width(ui.available_width() - 6.0),
        );
        let needle = self.plugin_search.trim().to_lowercase();
        let target = self.device;
        egui::ScrollArea::vertical()
            .id_salt("pluginlist")
            .max_height(160.0)
            .show(ui, |ui| {
                for p in list.iter().filter(|p| {
                    needle.is_empty()
                        || p.name.to_lowercase().contains(&needle)
                        || p.vendor.to_lowercase().contains(&needle)
                }) {
                    let r = ui
                        .horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(p.format.name()).size(9.0).weak());
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| ui.add(egui::Button::new(&p.name).frame(false).truncate()),
                                )
                                .inner
                            })
                            .inner
                        })
                        .inner
                        .on_hover_text(format!(
                            "{}\n{}\nClick to load as an instrument or an effect",
                            if p.vendor.is_empty() {
                                "—"
                            } else {
                                &p.vendor
                            },
                            p.path.display()
                        ));
                    egui::Popup::menu(&r).show(|ui| {
                        if ui.button("New instrument track").clicked() {
                            self.add_plugin_track(p.clone());
                        }
                        let fx_label = match target {
                            Some(DeviceTarget::Return(r)) => {
                                format!("Insert on Return {}", (b'A' + r as u8) as char)
                            }
                            Some(DeviceTarget::Master) => "Insert on Master".into(),
                            _ => "Insert on selected track".into(),
                        };
                        if ui
                            .add_enabled(
                                target.is_some() || self.selected_track.is_some(),
                                egui::Button::new(fx_label),
                            )
                            .clicked()
                        {
                            if self.device.is_none() {
                                self.device = self.selected_track.map(DeviceTarget::Track);
                            }
                            self.add_plugin_insert(p.clone());
                        }
                        let inst_target = self.selected_track.filter(|id| {
                            self.project
                                .track(*id)
                                .is_some_and(|t| t.kind == TrackKind::Instrument)
                        });
                        if ui
                            .add_enabled(
                                inst_target.is_some(),
                                egui::Button::new("Replace selected track's instrument"),
                            )
                            .clicked()
                        {
                            if let Some(t) = inst_target.and_then(|id| self.project.track_mut(id)) {
                                t.instrument = Instrument::plugin(p.clone());
                            }
                            self.history.label("Load instrument plug-in");
                            self.tab = Tab::Device;
                            self.device_view = 0;
                        }
                    });
                }
            });
    }

    pub(crate) fn add_plugin_track(&mut self, r: PluginRef) {
        let id = self
            .project
            .add_track(TrackKind::Instrument, InstrumentKind::Plugin, &r.name);
        if let Some(t) = self.project.track_mut(id) {
            t.instrument = Instrument::plugin(r);
        }
        self.history.label("Add plug-in track");
        self.select_track(id);
        self.tab = Tab::Device;
        self.device_view = 0;
    }

    pub(crate) fn add_plugin_insert(&mut self, r: PluginRef) {
        let Some(target) = self.device else { return };
        let ins = Insert::plugin(self.project.id(), r);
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
        self.history.label("Add plug-in");
        self.tab = Tab::Device;
        self.device_view = 1;
    }

    /// The plug-in manager window.
    pub(super) fn plugin_manager(&mut self, ctx: &egui::Context) {
        if !self.show_plugins {
            return;
        }
        let mut open = true;
        let mut remove_folder = None;
        egui::Window::new("Plug-ins")
            .open(&mut open)
            .default_width(520.0)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(
                        "Plektos hosts CLAP and VST3 plug-ins. Plug-ins run inside Plektos: \
                         only load ones you trust, and save often when trying new ones.",
                    )
                    .weak(),
                );
                ui.add_space(6.0);
                crug::caption(ui, "FOLDERS");
                for f in plugins::default_folders() {
                    ui.label(
                        RichText::new(format!(
                            "{}{}",
                            f.display(),
                            if f.exists() { "" } else { "  (not present)" }
                        ))
                        .size(11.0)
                        .color(if f.exists() {
                            ui.visuals().text_color()
                        } else {
                            ui.visuals().weak_text_color()
                        }),
                    );
                }
                for (i, f) in self.catalog.folders.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(f.display().to_string()).size(11.0));
                        if ui.small_button("Remove").clicked() {
                            remove_folder = Some(i);
                        }
                    });
                }
                ui.horizontal(|ui| {
                    if ui.button("Add folder…").clicked() {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            if !self.catalog.folders.contains(&dir) {
                                self.catalog.folders.push(dir);
                                self.catalog.save();
                                self.catalog.start_scan(false);
                            }
                        }
                    }
                    let scanning = self.catalog.scanning();
                    if ui
                        .add_enabled(!scanning, egui::Button::new("Rescan"))
                        .on_hover_text("Probe new and changed plug-ins")
                        .clicked()
                    {
                        self.catalog.start_scan(false);
                    }
                    if ui
                        .add_enabled(!scanning, egui::Button::new("Full rescan"))
                        .on_hover_text("Probe every plug-in again")
                        .clicked()
                    {
                        self.catalog.start_scan(true);
                    }
                    if let Some((done, total, name)) = &self.catalog.progress {
                        ui.spinner();
                        ui.label(format!("{}/{} {name}", done + 1, total.max(&1)));
                    } else if let Some(s) = &self.catalog.last_scan {
                        ui.label(RichText::new(s).weak());
                    }
                });
                ui.add_space(8.0);
                crug::caption(ui, "INSTALLED");
                let mut changed = false;
                egui::ScrollArea::vertical()
                    .id_salt("plugin_entries")
                    .max_height(260.0)
                    .show(ui, |ui| {
                        egui::Grid::new("plugin_grid")
                            .num_columns(4)
                            .striped(true)
                            .spacing([12.0, 4.0])
                            .show(ui, |ui| {
                                for e in self.catalog.registry.entries.iter_mut() {
                                    changed |= ui.checkbox(&mut e.enabled, "").changed();
                                    ui.label(&e.product.name);
                                    ui.label(RichText::new(&e.product.vendor).weak());
                                    ui.label(
                                        RichText::new(
                                            plugins::Format::from(e.product.format).name(),
                                        )
                                        .weak(),
                                    );
                                    ui.end_row();
                                }
                            });
                        if self.catalog.registry.entries.is_empty() {
                            ui.label(RichText::new("None found yet.").weak());
                        }
                    });
                if changed {
                    self.catalog.save();
                }
                if !self.catalog.registry.quarantine.is_empty() {
                    ui.add_space(8.0);
                    crug::caption(ui, "FAILED TO LOAD");
                    for (p, f) in &self.catalog.registry.quarantine {
                        ui.label(
                            RichText::new(format!("{} — {}", p.display(), f.reason))
                                .size(11.0)
                                .color(Accent::ORANGE),
                        );
                    }
                }
            });
        if let Some(i) = remove_folder {
            self.catalog.folders.remove(i);
            self.catalog.save();
        }
        self.show_plugins = open;
    }
}

/// Device-panel body for a loaded plug-in: name, editor button, parameters.
/// Returns true when the user changed something.
pub(super) fn plugin_panel(
    ui: &mut Ui,
    host: &mut Host,
    key: &str,
    plugin: &PluginRef,
    filter: &mut String,
    accent: Color32,
) -> bool {
    let mut touched = false;
    ui.vertical(|ui| {
        ui.set_width(300.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if plugin.vendor.is_empty() {
                    plugin.format.name().to_string()
                } else {
                    format!("{} · {}", plugin.vendor, plugin.format.name())
                })
                .size(11.0)
                .weak(),
            );
            let Some(slot) = host.slot(key) else {
                return;
            };
            let latency = slot.owner.latency_frames();
            if latency > 0 {
                ui.label(
                    RichText::new(format!("{latency} smp latency"))
                        .size(10.0)
                        .weak(),
                )
                .on_hover_text("Compensated: the track plays this much early");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let open = host.editor_open(key);
                let label = if open { "Close editor" } else { "Open editor" };
                if ui
                    .add(PillButton::new(label).size(Vec2::new(96.0, 22.0)))
                    .clicked()
                {
                    if open {
                        host.close_editor(key);
                    } else if let Err(e) = host.open_editor(key) {
                        if let Some(s) = host.slot_mut(key) {
                            s.error = Some(format!("No editor: {e}"));
                        }
                    }
                }
            });
        });
        match host.slot(key) {
            None => {
                ui.label(
                    RichText::new(format!(
                        "Not loaded. Check that {} still exists.",
                        plugin.path.display()
                    ))
                    .color(Accent::ORANGE),
                );
                return;
            }
            Some(s) => {
                if let Some(e) = &s.error {
                    ui.label(RichText::new(e).size(11.0).color(Accent::ORANGE));
                }
            }
        }
        let infos = host.parameters(key);
        let mut rows: Vec<Param> = infos
            .iter()
            .map(|p| {
                let span = (p.max - p.min).max(f64::EPSILON);
                let norm = ((p.value - p.min) / span) as f32;
                let text = if p.min == 0.0 && p.max == 1.0 {
                    String::new()
                } else if p.max - p.min >= 100.0 {
                    format!("{:.0}", p.value)
                } else {
                    format!("{:.2}", p.value)
                };
                Param::new(p.id, p.name.clone(), norm)
                    .default_value(((p.default - p.min) / span) as f32)
                    .text(text)
                    .read_only(p.flags & soniclaw::host::studio::READ_ONLY != 0)
            })
            .collect();
        let edits = ParameterList::new(&mut rows)
            .filter(filter)
            .size(Vec2::new(
                300.0,
                (ui.available_height() - 4.0).clamp(90.0, 260.0),
            ))
            .accent(accent)
            .id_salt(("plugin_params", key))
            .show(ui);
        for e in edits {
            if let ParamEdit::Set(id, v) = e {
                if let Some(p) = infos.iter().find(|p| p.id == id) {
                    let value = p.min + (p.max - p.min) * v as f64;
                    if let Err(e) = host.set_parameter(key, id, value) {
                        if let Some(s) = host.slot_mut(key) {
                            s.error = Some(e);
                        }
                    }
                    touched = true;
                }
            }
        }
    });
    touched
}
