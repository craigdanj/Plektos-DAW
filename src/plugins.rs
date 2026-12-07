//! CLAP and VST3 plug-in hosting, through Soniclaw's `soniclaw-host`.
//!
//! * [`Catalog`] — the scanned plug-in list (`~/.nebular/plugins.json`). Each
//!   module is probed in a child process (`nebular --native-scan-child …`), so a
//!   plug-in that crashes while being scanned is quarantined instead of taking
//!   Nebular down.
//! * [`Host`] — the live instances. Each instrument or insert slot owns a
//!   Soniclaw Studio [`Owner`] on the thread that built it; its processor runs
//!   inside the engine like any other insert.
//! * [`PluginStates`] — saved plug-in state (parameters plus the plug-in's own
//!   opaque chunk), stored in the project file.
//!
//! Plug-ins run inside Nebular's process: a plug-in that crashes while
//! playing takes Nebular with it.

use crate::project::Project;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use soniclaw::core::{AudioProcessor, ProcessSpec};
use soniclaw::host::formats::{PluginFormat, Product, TrustedLoader};
use soniclaw::host::studio::{
    isolation_adapter::TrustedHelpers, registry, Mode, NativeFactory, Owner,
};
use soniclaw::host::ParameterInfo;
use soniclaw::studio::native_state::{Blob, Metadata};
use soniclaw::studio::Descriptor;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

// ---------------------------------------------------------------------------
// References and saved state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Clap,
    Vst3,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Clap => "CLAP",
            Format::Vst3 => "VST3",
        }
    }
    fn kind(self) -> &'static str {
        match self {
            Format::Clap => "clap",
            Format::Vst3 => "vst3",
        }
    }
    fn soniclaw(self) -> PluginFormat {
        match self {
            Format::Clap => PluginFormat::Clap,
            Format::Vst3 => PluginFormat::Vst3,
        }
    }
    fn from_soniclaw(f: PluginFormat) -> Self {
        match f {
            PluginFormat::Clap => Format::Clap,
            PluginFormat::Vst3 => Format::Vst3,
        }
    }
}

impl From<PluginFormat> for Format {
    fn from(f: PluginFormat) -> Self {
        Format::from_soniclaw(f)
    }
}

/// Which plug-in an instrument or insert slot loads.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PluginRef {
    pub format: Format,
    /// Module file or bundle.
    pub path: PathBuf,
    /// CLAP plug-in ID or VST3 class ID.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub vendor: String,
}

impl PluginRef {
    pub fn from_product(p: &Product) -> Self {
        Self {
            format: Format::from_soniclaw(p.format),
            path: p.path.clone(),
            id: p.id.clone(),
            name: p.name.clone(),
            vendor: p.vendor.clone(),
        }
    }
    pub fn label(&self) -> String {
        format!("{} ({})", self.name, self.format.name())
    }
}

/// Engine key of a track's instrument slot.
pub fn instrument_key(track: u64) -> String {
    format!("inst{track}")
}
/// Engine key of an insert slot.
pub fn insert_key(insert: u64) -> String {
    format!("fx{insert}")
}

/// Plug-in states by slot key, saved in the project.
#[derive(Clone, Debug, Default)]
pub struct PluginStates(pub BTreeMap<String, Blob>);

impl PartialEq for PluginStates {
    fn eq(&self, o: &Self) -> bool {
        self.0.len() == o.0.len()
            && self.0.iter().zip(&o.0).all(|((ka, a), (kb, b))| {
                ka == kb
                    && a.metadata().sha256 == b.metadata().sha256
                    && a.metadata().parameters == b.metadata().parameters
            })
    }
}

#[derive(Serialize, Deserialize)]
struct StoredState {
    meta: Metadata,
    data: String,
}

impl Serialize for PluginStates {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let map: BTreeMap<&String, StoredState> = self
            .0
            .iter()
            .map(|(k, b)| {
                (
                    k,
                    StoredState {
                        meta: b.metadata().clone(),
                        data: base64_encode(b.bytes()),
                    },
                )
            })
            .collect();
        map.serialize(s)
    }
}

impl<'de> Deserialize<'de> for PluginStates {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let map = BTreeMap::<String, StoredState>::deserialize(d)?;
        let mut out = BTreeMap::new();
        for (k, s) in map {
            // a damaged state loads the plug-in with its defaults rather than failing the project
            let Some(bytes) = base64_decode(&s.data) else {
                continue;
            };
            if let Ok(b) = Blob::from_stored(s.meta, bytes) {
                out.insert(k, b);
            }
        }
        Ok(PluginStates(out))
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(B64[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace()) {
        if c == b'=' {
            break;
        }
        let v = B64.iter().position(|x| *x == c)? as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Catalog and scanning
// ---------------------------------------------------------------------------

/// Called first thing in `main`: `nebular --native-scan-child FORMAT MODULE OUTPUT`.
/// Returns true if this process was a scan child (and should exit).
pub fn scan_child(args: &[String]) -> bool {
    let Some(i) = args.iter().position(|a| a == "--native-scan-child") else {
        return false;
    };
    let (Some(format), Some(module), Some(out)) =
        (args.get(i + 1), args.get(i + 2), args.get(i + 3))
    else {
        std::process::exit(2);
    };
    let format = if format == "vst3" {
        PluginFormat::Vst3
    } else {
        PluginFormat::Clap
    };
    // SAFETY: this is the supervised child process; a crash here only fails the scan.
    match unsafe { registry::child(format, Path::new(module), Path::new(out)) } {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("scan: {e}");
            std::process::exit(1)
        }
    }
}

/// Standard plug-in folders for this platform (only those that exist are scanned).
pub fn default_folders() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    let mut v = Vec::new();
    for var in ["CLAP_PATH", "VST3_PATH"] {
        if let Some(p) = std::env::var_os(var) {
            v.extend(std::env::split_paths(&p));
        }
    }
    if cfg!(target_os = "macos") {
        for f in ["CLAP", "VST3"] {
            v.push(home.join("Library/Audio/Plug-Ins").join(f));
            v.push(PathBuf::from("/Library/Audio/Plug-Ins").join(f));
        }
    } else if cfg!(windows) {
        if let Some(c) = std::env::var_os("COMMONPROGRAMFILES") {
            v.push(PathBuf::from(&c).join("CLAP"));
            v.push(PathBuf::from(&c).join("VST3"));
        }
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            v.push(PathBuf::from(l).join("Programs/Common/CLAP"));
        }
    } else {
        v.push(home.join(".clap"));
        v.push(PathBuf::from("/usr/lib/clap"));
        v.push(PathBuf::from("/usr/local/lib/clap"));
        v.push(home.join(".vst3"));
        v.push(PathBuf::from("/usr/lib/vst3"));
        v.push(PathBuf::from("/usr/local/lib/vst3"));
    }
    v
}

/// Plug-in modules under `root` (a module file or bundle counts as one).
pub fn find_modules(root: &Path) -> Vec<(Format, PathBuf)> {
    fn walk(p: &Path, depth: usize, out: &mut Vec<(Format, PathBuf)>) {
        let ext = p
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase());
        let Ok(meta) = std::fs::metadata(p) else {
            return;
        };
        match ext.as_deref() {
            Some("vst3") => {
                out.push((Format::Vst3, p.to_path_buf()));
                return;
            }
            Some("clap") if meta.is_file() => {
                out.push((Format::Clap, p.to_path_buf()));
                return;
            }
            Some("clap") if p.join("Contents/MacOS").is_dir() => {
                if let Ok(rd) = std::fs::read_dir(p.join("Contents/MacOS")) {
                    for e in rd.flatten().take(8) {
                        if e.path().is_file() {
                            out.push((Format::Clap, e.path()));
                        }
                    }
                }
                return;
            }
            _ => {}
        }
        if meta.is_dir() && depth < 4 && out.len() < 1024 {
            if let Ok(rd) = std::fs::read_dir(p) {
                let mut kids: Vec<_> = rd.flatten().map(|e| e.path()).collect();
                kids.sort();
                for k in kids {
                    walk(&k, depth + 1, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, 0, &mut out);
    out
}

pub enum ScanMsg {
    Progress {
        done: usize,
        total: usize,
        module: PathBuf,
    },
    Report(Box<registry::Report>),
    Done,
}

/// The scanned plug-in list.
pub struct Catalog {
    pub registry: registry::Registry,
    /// Extra folders the user added.
    pub folders: Vec<PathBuf>,
    scan: Option<mpsc::Receiver<ScanMsg>>,
    pub progress: Option<(usize, usize, String)>,
    pub last_scan: Option<String>,
    path: PathBuf,
}

#[derive(Serialize, Deserialize, Default)]
struct CatalogFile {
    #[serde(default)]
    folders: Vec<PathBuf>,
    #[serde(default)]
    registry: Option<registry::Registry>,
}

impl Catalog {
    pub fn load(path: PathBuf) -> Self {
        let file: CatalogFile = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let registry = file
            .registry
            .filter(|r| r.validate().is_ok())
            .unwrap_or_default();
        Self {
            registry,
            folders: file.folders,
            scan: None,
            progress: None,
            last_scan: None,
            path,
        }
    }

    pub fn save(&self) {
        let f = CatalogFile {
            folders: self.folders.clone(),
            registry: Some(self.registry.clone()),
        };
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string_pretty(&f) {
            let _ = std::fs::write(&self.path, s);
        }
    }

    /// Every folder that will be scanned.
    pub fn all_folders(&self) -> Vec<PathBuf> {
        let mut v = default_folders();
        v.extend(self.folders.iter().cloned());
        v.dedup();
        v
    }

    /// Enabled plug-ins, sorted by name.
    pub fn plugins(&self) -> Vec<PluginRef> {
        let mut v: Vec<_> = self
            .registry
            .entries
            .iter()
            .filter(|e| e.enabled && e.product.path.exists())
            .map(|e| PluginRef::from_product(&e.product))
            .collect();
        v.sort_by_key(|p| p.name.to_lowercase());
        v
    }

    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    /// Scan every folder in the background. With `full`, unchanged modules are probed again.
    pub fn start_scan(&mut self, full: bool) {
        if self.scan.is_some() {
            return;
        }
        let folders = self.all_folders();
        let known: BTreeMap<PathBuf, String> = if full {
            BTreeMap::new()
        } else {
            self.registry
                .entries
                .iter()
                .map(|e| (e.product.path.clone(), e.fingerprint.clone()))
                .chain(
                    self.registry
                        .quarantine
                        .iter()
                        .map(|(p, f)| (p.clone(), f.fingerprint.clone())),
                )
                .collect()
        };
        let (tx, rx) = mpsc::channel();
        self.scan = Some(rx);
        self.progress = Some((0, 0, String::new()));
        std::thread::spawn(move || {
            let helper = std::env::current_exe().ok();
            let mut modules: Vec<(Format, PathBuf)> = Vec::new();
            for f in folders.iter().filter(|f| f.exists()) {
                for m in find_modules(f) {
                    if !modules.iter().any(|x| x.1 == m.1) {
                        modules.push(m);
                    }
                }
            }
            let total = modules.len();
            for (i, (format, module)) in modules.into_iter().enumerate() {
                let _ = tx.send(ScanMsg::Progress {
                    done: i,
                    total,
                    module: module.clone(),
                });
                let canon = module.canonicalize().unwrap_or(module.clone());
                if let Some(fp) = known.get(&canon) {
                    if registry::fingerprint(&canon).ok().as_ref() == Some(fp) {
                        continue;
                    }
                }
                let Some(helper) = helper.as_ref() else { break };
                // SAFETY: the helper is this executable; the module only runs inside the
                // supervised child process, which is killed on timeout.
                match unsafe {
                    registry::scan(helper, &module, format.soniclaw(), Duration::from_secs(20))
                } {
                    Ok(r) => {
                        let _ = tx.send(ScanMsg::Report(Box::new(r)));
                    }
                    Err(e) => eprintln!("scan {}: {e}", module.display()),
                }
            }
            let _ = tx.send(ScanMsg::Done);
        });
    }

    /// Apply finished scan results. Returns true when the scan just finished.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.scan else { return false };
        let mut finished = false;
        let mut reports = Vec::new();
        while let Ok(m) = rx.try_recv() {
            match m {
                ScanMsg::Progress {
                    done,
                    total,
                    module,
                } => {
                    self.progress = Some((
                        done,
                        total,
                        module
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    ))
                }
                ScanMsg::Report(r) => reports.push(*r),
                ScanMsg::Done => finished = true,
            }
        }
        for r in reports {
            let _ = self.registry.apply(r);
        }
        if finished {
            self.scan = None;
            self.progress = None;
            // drop plug-ins whose modules were deleted
            self.registry.entries.retain(|e| e.product.path.exists());
            self.registry.quarantine.retain(|p, _| p.exists());
            let n = self.registry.entries.len();
            let q = self.registry.quarantine.len();
            self.last_scan = Some(if q > 0 {
                format!("{n} plug-ins, {q} failed to load")
            } else {
                format!("{n} plug-ins")
            });
            self.save();
        }
        finished
    }

    /// Wait for a running scan to finish (tests and the command line).
    pub fn finish_scan(&mut self) {
        while self.scan.is_some() {
            self.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

// ---------------------------------------------------------------------------
// Live instances
// ---------------------------------------------------------------------------

/// One loaded plug-in.
pub struct Slot {
    pub owner: Owner,
    pub plugin: PluginRef,
    pub instrument: bool,
    /// Processing was stopped to take a snapshot; the slot must be rebuilt.
    pub stale: bool,
    pub error: Option<String>,
}

/// Every plug-in instance belonging to one engine.
pub struct Host {
    mode: Mode,
    spec: ProcessSpec,
    tempo: f64,
    trusted: BTreeSet<PathBuf>,
    loader: Option<TrustedLoader>,
    slots: HashMap<String, Slot>,
    /// Latest known state per slot key (survives removal, so undo restores it).
    states: BTreeMap<String, Blob>,
    /// Owners whose processors may still be in the engine.
    retiring: Vec<Owner>,
    edited: bool,
    /// Editors closed by a snapshot, reopened when their plug-in is reloaded.
    reopen: BTreeSet<String>,
    /// Automatic reloads per slot after a plug-in stopped itself.
    restarts: HashMap<String, u32>,
}

impl Host {
    pub fn new(spec: ProcessSpec, offline: bool) -> Self {
        Self {
            mode: if offline { Mode::Offline } else { Mode::Live },
            spec,
            tempo: 120.0,
            trusted: BTreeSet::new(),
            loader: None,
            slots: HashMap::new(),
            states: BTreeMap::new(),
            retiring: Vec::new(),
            edited: false,
            reopen: BTreeSet::new(),
            restarts: HashMap::new(),
        }
    }

    pub fn set_tempo(&mut self, bpm: f64) {
        self.tempo = bpm.clamp(10.0, 999.0);
    }

    /// Forget cached states (a different project was opened).
    pub fn reset_states(&mut self) {
        self.states.clear();
    }

    /// Adopt states from a project for slots that have none cached.
    pub fn seed(&mut self, states: &PluginStates) {
        for (k, b) in &states.0 {
            self.states.entry(k.clone()).or_insert_with(|| b.clone());
        }
    }

    pub fn slot(&self, key: &str) -> Option<&Slot> {
        self.slots.get(key)
    }
    pub fn slot_mut(&mut self, key: &str) -> Option<&mut Slot> {
        self.slots.get_mut(key)
    }
    pub fn is_stale(&self, key: &str) -> bool {
        self.slots.get(key).is_some_and(|s| s.stale)
    }
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.slots.keys()
    }
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    fn loader(&mut self, path: &Path) -> Result<&TrustedLoader, String> {
        let canon = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if self.loader.is_none() || !self.trusted.contains(&canon) {
            self.trusted.insert(canon);
            let paths: Vec<PathBuf> = self.trusted.iter().cloned().collect();
            // SAFETY: only modules the user scanned and loaded into a project are trusted;
            // the loader lives on this (control) thread with the owners it creates.
            self.loader = Some(unsafe { TrustedLoader::new(&paths) }.map_err(|e| e.to_string())?);
        }
        Ok(self.loader.as_ref().unwrap())
    }

    fn descriptor(id: &str, r: &PluginRef, instrument: bool, has_state: bool) -> Descriptor {
        let mut state = serde_json::json!({
            "path": r.path.canonicalize().unwrap_or(r.path.clone()),
            "role": if instrument { "instrument" } else { "effect" },
            "native_state": has_state,
        });
        state[if r.format == Format::Clap {
            "plugin_id"
        } else {
            "class_id"
        }] = serde_json::json!(r.id);
        Descriptor {
            id: id.into(),
            kind: r.format.kind().into(),
            state,
        }
    }

    /// Snapshot a slot (stopping its processing) into the state cache.
    fn capture(&mut self, key: &str) {
        if let Some(s) = self.slots.get_mut(key) {
            if !s.stale {
                if s.owner.editor_open() {
                    self.reopen.insert(key.to_string());
                }
                match s.owner.snapshot() {
                    Ok(b) => {
                        self.states.insert(key.to_string(), b);
                    }
                    Err(e) => s.error = Some(format!("state not saved: {e}")),
                }
                s.stale = true;
            }
        }
    }

    /// Create (or re-create, keeping its state) the plug-in for `key`.
    /// Returns the processor for the engine and its latency in frames.
    pub fn instantiate(
        &mut self,
        key: &str,
        r: &PluginRef,
        instrument: bool,
    ) -> Result<(Box<dyn AudioProcessor>, usize), String> {
        if self.slots.contains_key(key) {
            self.capture(key);
            self.retire(key);
        }
        let mut timeline = soniclaw::transport::Timeline::default();
        timeline.tempo[0].bpm = self.tempo;
        let state = self
            .states
            .get(key)
            .filter(|b| {
                let id = &b.metadata().identity;
                id.format == r.format.kind() && id.product == r.id
            })
            .cloned();
        let title = key.to_string();
        let mut desc = Self::descriptor(&title, r, instrument, state.is_some());
        let mut states = soniclaw::studio::native_state::States::new();
        if let Some(b) = state {
            // the module may have moved since it was saved
            let module = PathBuf::from(desc.state["path"].as_str().unwrap_or_default());
            match b.rebind(module) {
                Ok(b) => {
                    states.insert(title, b);
                }
                Err(_) => desc.state["native_state"] = serde_json::json!(false),
            }
        }
        let (spec, mode) = (self.spec, self.mode);
        let loader = self.loader(&r.path)?;
        let helpers = TrustedHelpers::default();
        let mut buses = soniclaw::studio::native_buses::Registry::default();
        let assets = soniclaw::clips::Assets::new();
        let mut owners = Vec::new();
        let mut f = NativeFactory {
            spec,
            helpers: &helpers,
            bus_graph: &mut buses,
            mode,
            timeline: &timeline,
            assets: &assets,
            states: &states,
            loader,
            owners: &mut owners,
            last_error: None,
        };
        let built = f
            .create_detailed(&desc)
            .map_err(|e| format!("{}: {e}", r.name))?;
        let owner = owners.pop().ok_or("plug-in did not start")?;
        let latency = built.processor.latency_frames().max(owner.latency_frames());
        self.slots.insert(
            key.to_string(),
            Slot {
                owner,
                plugin: r.clone(),
                instrument,
                stale: false,
                error: None,
            },
        );
        if self.reopen.remove(key) {
            if let Err(e) = self.open_editor(key) {
                if let Some(s) = self.slots.get_mut(key) {
                    s.error = Some(format!("No editor: {e}"));
                }
            }
        }
        Ok((built.processor, latency))
    }

    /// Unload `key` (its processor is being removed from the engine).
    pub fn remove(&mut self, key: &str) {
        self.capture(key);
        self.retire(key);
        self.reopen.remove(key);
    }

    fn retire(&mut self, key: &str) {
        if let Some(mut s) = self.slots.remove(key) {
            s.owner.close_editor(0);
            self.retiring.push(s.owner);
        }
    }

    /// Owners retired since the last call; drop them once the engine has let go
    /// of their processors.
    pub fn take_retiring(&mut self) -> Vec<Owner> {
        std::mem::take(&mut self.retiring)
    }

    /// Snapshot every plug-in for saving. This stops their processing; the
    /// controller rebuilds them on its next sync.
    pub fn snapshot_all(&mut self) -> PluginStates {
        let keys: Vec<String> = self.slots.keys().cloned().collect();
        for k in keys {
            self.capture(&k);
        }
        PluginStates(self.states.clone())
    }

    /// States to save, for slots in `project` only.
    pub fn states_for(&self, project: &Project) -> PluginStates {
        let keys: BTreeSet<String> = project_keys(project).into_iter().collect();
        PluginStates(
            self.states
                .iter()
                .filter(|(k, _)| keys.contains(*k))
                .map(|(k, b)| (k.clone(), b.clone()))
                .collect(),
        )
    }

    /// Service plug-in requests and editor windows (call every UI frame).
    pub fn poll(&mut self) {
        let mut restart = Vec::new();
        for (k, s) in self.slots.iter_mut().filter(|(_, s)| !s.stale) {
            if let Err(e) = s.owner.poll() {
                // the plug-in stopped itself (e.g. its parameter set changed): reload it
                // with its state, a couple of times at most
                let n = self.restarts.entry(k.clone()).or_insert(0);
                if *n < 2 {
                    *n += 1;
                    restart.push(k.clone());
                } else {
                    s.error = Some(e.to_string());
                }
            }
            // knobs turned in the plug-in's own window
            if !s.owner.take_editor_edits().is_empty() {
                self.edited = true;
            }
        }
        // the controller rebuilds stale slots on its next sync
        for k in restart {
            self.capture(&k);
        }
    }

    /// True once after the user changed a plug-in in its own window.
    pub fn take_edited(&mut self) -> bool {
        std::mem::take(&mut self.edited)
    }

    pub fn parameters(&self, key: &str) -> Vec<ParameterInfo> {
        self.slots
            .get(key)
            .and_then(|s| s.owner.parameters(0))
            .map(|p| p.to_vec())
            .unwrap_or_default()
    }

    pub fn set_parameter(&mut self, key: &str, id: u32, value: f64) -> Result<(), String> {
        let s = self.slots.get_mut(key).ok_or("plug-in not loaded")?;
        if s.stale {
            return Err("plug-in is restarting".into());
        }
        s.owner
            .set_parameter(0, id, value)
            .map_err(|e| e.to_string())
    }

    pub fn editor_open(&self, key: &str) -> bool {
        self.slots.get(key).is_some_and(|s| s.owner.editor_open())
    }

    /// Open the plug-in's own window: embedded in a Nebular-owned window where the
    /// platform supports it, otherwise the plug-in's floating window.
    pub fn open_editor(&mut self, key: &str) -> Result<(), String> {
        use soniclaw::host::editor_workspace::{Mode as EditorMode, State};
        use soniclaw::host::studio::Backend;
        let s = self.slots.get_mut(key).ok_or("plug-in not loaded")?;
        if s.stale {
            return Err("plug-in is restarting".into());
        }
        let entry = s.owner.entry.clone();
        let title = s.plugin.name.clone();
        let mut ws = State::new(&entry);
        if cfg!(not(target_os = "linux")) {
            ws.mode = EditorMode::Floating;
        }
        match &mut s.owner.backend {
            // opened directly (not through the owner) to title the window after the plug-in
            Backend::Clap(rack) => match ws.open(rack, 0, &title, &entry) {
                Ok(_) => Ok(()),
                Err(first) => {
                    ws.mode = EditorMode::Floating;
                    ws.open(rack, 0, &title, &entry)
                        .map(|_| ())
                        .map_err(|e| format!("{first}; {e}"))
                }
            },
            _ => s
                .owner
                .open_editor(&ws)
                .map(|_| ())
                .map_err(|e| e.to_string()),
        }
    }

    pub fn close_editor(&mut self, key: &str) {
        if let Some(s) = self.slots.get_mut(key) {
            s.owner.close_editor(0);
        }
    }

    /// Unload everything now. Only safe once the engine no longer runs these processors.
    pub fn take_all(&mut self) -> Vec<Owner> {
        let mut v = self.take_retiring();
        v.extend(self.slots.drain().map(|(_, s)| s.owner));
        v
    }
}

/// Slot keys used by `project`.
pub fn project_keys(project: &Project) -> Vec<String> {
    let mut v = Vec::new();
    for t in &project.tracks {
        if t.instrument.plugin.is_some() {
            v.push(instrument_key(t.id));
        }
        v.extend(
            t.inserts
                .iter()
                .filter(|i| i.plugin.is_some())
                .map(|i| insert_key(i.id)),
        );
    }
    for r in &project.returns {
        v.extend(
            r.fx.iter()
                .filter(|i| i.plugin.is_some())
                .map(|i| insert_key(i.id)),
        );
    }
    v.extend(
        project
            .master
            .inserts
            .iter()
            .filter(|i| i.plugin.is_some())
            .map(|i| insert_key(i.id)),
    );
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_round_trip() {
        for n in 0..40usize {
            let data: Vec<u8> = (0..n).map(|i| (i * 37 + 11) as u8).collect();
            let e = base64_encode(&data);
            assert_eq!(base64_decode(&e).unwrap(), data);
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
    }
}
