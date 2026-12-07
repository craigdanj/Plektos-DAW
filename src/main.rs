//! Plektos — a native DAW. Audio: Soniclaw. Interface: crug.

use plektos::{audio::Audio, demo, render, ui};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    // plug-in scans run this executable as a supervised child
    if plektos::plugins::scan_child(&args) {
        return Ok(());
    }
    let arg = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1).cloned())
    };
    let flag = |k: &str| args.iter().any(|a| a == k);
    if flag("--help") || flag("-h") {
        println!("plektos [project.plektos] [--demo] [--no-audio] [--list-devices]\n        [--render out.wav [--project p.plektos]] [--screenshot out.png [--tab editor|mixer|device]]");
        return Ok(());
    }
    if flag("--list-devices") {
        for (i, n) in Audio::output_devices().iter().enumerate() {
            println!("Output {i}: {n}");
        }
        for (i, n) in Audio::input_devices().iter().enumerate() {
            println!("Input {i}: {n}");
        }
        for (i, n) in Audio::midi_ports().iter().enumerate() {
            println!("MIDI {i}: {n}");
        }
        return Ok(());
    }
    // first positional argument ending in .plektos (or the older .nebular/.cadence) opens that project
    let project = arg("--project")
        .or_else(|| {
            args.iter()
                .skip(1)
                .find(|a| {
                    [".plektos", ".nebular", ".cadence"]
                        .iter()
                        .any(|e| a.ends_with(e))
                })
                .cloned()
        })
        .map(PathBuf::from);
    if let Some(out) = arg("--render") {
        let (p, base) = match &project {
            Some(path) => (
                serde_json::from_str(&std::fs::read_to_string(path)?)?,
                path.parent().map(|d| d.to_path_buf()),
            ),
            None => (
                demo::demo_project(Some(&ui::settings::home().join("demo"))),
                None,
            ),
        };
        let peak = render::export(
            &p,
            base,
            std::path::Path::new(&out),
            48_000,
            render::BitDepth::Int24,
            |_| {},
        )?;
        println!("Rendered {out} (peak {peak:.1} dBFS)");
        return Ok(());
    }
    ui::run(ui::Options {
        project,
        no_audio: flag("--no-audio"),
        screenshot: arg("--screenshot"),
        tab: arg("--tab"),
        demo: flag("--demo"),
        play: flag("--play"),
    })
}
