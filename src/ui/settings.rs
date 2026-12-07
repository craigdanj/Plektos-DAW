//! App preferences, stored in `~/.plektos/settings.json`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub output: Option<String>,
    pub input: Option<String>,
    pub mono_input: bool,
    pub sample_rate: u32,
    pub midi: Option<String>,
    /// Measured recording round-trip latency in ms (None = not calibrated).
    pub record_latency_ms: Option<f32>,
    /// Input trim in dB.
    pub input_trim_db: f32,
    pub palette: String,
    pub skin: String,
    pub recent: Vec<String>,
    pub last_project: Option<String>,
    pub window: Option<[f32; 2]>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            output: None,
            input: None,
            mono_input: false,
            sample_rate: 48_000,
            midi: None,
            input_trim_db: 0.0,
            record_latency_ms: None,
            palette: "slate".into(),
            skin: "skeuomorphic".into(),
            recent: Vec::new(),
            last_project: None,
            window: None,
        }
    }
}

/// `~/.plektos`. On first use, settings and the plug-in list are copied from
/// the folder of the app's previous name (`~/.nebular`, then `~/.cadence`).
/// Old folders are left in place: older projects can reference the demo
/// sample and recordings stored in them.
pub fn home() -> PathBuf {
    let base = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join(".plektos");
    if !dir.exists() {
        if let Some(old) = [".nebular", ".cadence"]
            .iter()
            .map(|d| base.join(d))
            .find(|d| d.is_dir())
        {
            if std::fs::create_dir_all(&dir).is_ok() {
                for f in ["settings.json", "plugins.json"] {
                    let _ = std::fs::copy(old.join(f), dir.join(f));
                }
            }
        }
    }
    dir
}

impl Settings {
    pub fn load() -> Self {
        std::fs::read_to_string(home().join("settings.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        let dir = home();
        if std::fs::create_dir_all(&dir).is_ok() {
            if let Ok(s) = serde_json::to_string_pretty(self) {
                let _ = std::fs::write(dir.join("settings.json"), s);
            }
        }
    }
    pub fn add_recent(&mut self, path: &str) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_string());
        self.recent.truncate(8);
        self.last_project = Some(path.to_string());
    }
    pub fn theme(&self) -> crug::Theme {
        let palette = match self.palette.as_str() {
            "graphite" => crug::Palette::graphite(),
            "amber" => crug::Palette::amber(),
            "daylight" => crug::Palette::daylight(),
            _ => crug::Palette::slate(),
        };
        let t = if self.skin == "flat" {
            crug::Theme::flat()
        } else {
            crug::Theme::skeuomorphic()
        };
        t.with_palette(palette)
    }
}
