//! Small UI helpers shared by the panels.

use crate::params::{Control, ParamSpec};
use crug::prelude::*;
use egui::{Color32, Response, Ui, Vec2};

pub fn color(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

pub fn fmt_pan(v: f32) -> String {
    if v.abs() < 0.01 {
        "C".into()
    } else if v < 0.0 {
        format!("L{:.0}", -v * 100.0)
    } else {
        format!("R{:.0}", v * 100.0)
    }
}

/// Linear peak → dBFS (floored).
pub fn lin_db(v: f32) -> f32 {
    if v <= 1e-6 {
        -120.0
    } else {
        20.0 * v.log10()
    }
}

/// `bar.beat.tick` for a beat position.
pub fn bbt(beat: f32, bpb: u32) -> String {
    let bpb = bpb.max(1) as f32;
    let bar = (beat / bpb).floor() as i64 + 1;
    let b = (beat % bpb).floor() as i64 + 1;
    let tick = (beat.fract() * 960.0) as i64;
    format!("{bar}.{b}.{tick:03}")
}

/// `m:ss.mmm` for seconds.
pub fn clock(secs: f64) -> String {
    let m = (secs / 60.0).floor();
    let s = secs - m * 60.0;
    format!("{}:{:06.3}", m as i64, s)
}

/// Short label for a knob (drops a "Band 1"-style prefix).
fn short(name: &str) -> String {
    let n = name
        .strip_prefix("F. ")
        .map(|s| format!("F {s}"))
        .unwrap_or_else(|| name.to_string());
    n.to_uppercase()
}

/// A control for one parameter, picked from its spec. Returns the response
/// (`changed()` when the user edited it).
pub fn param_control(
    ui: &mut Ui,
    spec: &ParamSpec,
    value: &mut f32,
    accent: Color32,
    diameter: f32,
) -> Response {
    match spec.control {
        Control::Choice(names) => {
            let mut idx = value.round().clamp(0.0, (names.len() - 1) as f32) as usize;
            let r = ui
                .vertical_centered(|ui| {
                    let r = ui.add(
                        Selector::new(&mut idx, names)
                            .size(Vec2::new(diameter * 1.9, 26.0))
                            .tint(accent)
                            .wrap(true),
                    );
                    ui.label(egui::RichText::new(short(&spec.name)).size(10.0).weak());
                    r
                })
                .inner;
            if r.changed() {
                *value = idx as f32;
            }
            r
        }
        Control::Toggle => {
            let mut on = *value >= 0.5;
            let r = ui
                .vertical_centered(|ui| {
                    let r = ui.add(Switch::new(&mut on).accent(accent));
                    ui.label(egui::RichText::new(short(&spec.name)).size(10.0).weak());
                    r
                })
                .inner;
            if r.changed() {
                *value = if on { 1.0 } else { 0.0 };
            }
            r
        }
        Control::Continuous | Control::Stepped => {
            let s = spec.clone();
            let mut k = Knob::new(value, spec.min..=spec.max)
                .diameter(diameter)
                .label(short(&spec.name))
                .accent(accent)
                .default_value(spec.default)
                .formatter(move |v| s.format(v));
            if spec.log {
                k = k.logarithmic();
            }
            if spec.min < 0.0 && spec.max > 0.0 && (spec.min + spec.max).abs() < 1e-3 {
                k = k.bipolar();
            }
            if spec.control == Control::Stepped {
                k = k.step(1.0);
            }
            ui.add(k)
        }
    }
}

/// Lay out `indices` of `specs` as a wrapping grid of controls.
pub fn param_grid(
    ui: &mut Ui,
    specs: &[ParamSpec],
    values: &mut [f32],
    indices: &[usize],
    accent: Color32,
    diameter: f32,
) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
        for &i in indices {
            if let (Some(spec), Some(v)) = (specs.get(i), values.get_mut(i)) {
                ui.scope(|ui| {
                    ui.set_width(diameter * 2.0);
                    changed |= param_control(ui, spec, v, accent, diameter).changed();
                });
            }
        }
    });
    changed
}
