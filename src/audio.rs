//! Audio and MIDI devices.
//!
//! * **Output** — Soniclaw's `OutputHost` runs the engine on the default (or
//!   chosen) output.
//! * **Duplex** — when an input device is chosen, Soniclaw's `DuplexHost`
//!   delivers input samples to the engine for recording and monitoring.
//! * **Preview** — when no device can be opened the engine runs on a paced
//!   background thread so the transport and meters still move (audio is
//!   discarded).

use crate::engine::{control::Controller, Engine, MAX_BLOCK};
use soniclaw::core::{Event, MidiMessage, ProcessSpec};
use soniclaw::device::{
    event_channel, DeviceCatalog, DuplexHost, DuplexOptions, EventSender, OutputHost,
    SessionControls, Telemetry,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Where live notes go.
pub enum NoteSink {
    Live(EventSender),
    Preview(rtrb::Producer<MidiMessage>),
    None,
}

impl NoteSink {
    pub fn send(&mut self, m: MidiMessage) {
        match self {
            NoteSink::Live(s) => {
                s.send(m);
            }
            NoteSink::Preview(p) => {
                let _ = p.push(m);
            }
            NoteSink::None => {}
        }
    }
}

struct Preview {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

enum Host {
    Output(#[allow(dead_code)] OutputHost),
    Duplex(#[allow(dead_code)] DuplexHost),
    Preview(#[allow(dead_code)] Preview),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceChoice {
    /// Output device name (None = system default).
    pub output: Option<String>,
    /// Input device name (None = no input; output-only mode).
    pub input: Option<String>,
    /// Use the input's first channel on both sides.
    pub mono_input: bool,
    pub sample_rate: u32,
}

pub struct Audio {
    host: Option<Host>,
    pub ui: NoteSink,
    midi: Arc<Mutex<NoteSink>>,
    midi_conn: Option<soniclaw::midi::native::Connection>,
    pub midi_port: Option<String>,
    pub status: String,
    pub live: bool,
    pub duplex: bool,
    pub sample_rate: u32,
    pub choice: DeviceChoice,
    pub telemetry: Option<Arc<Telemetry>>,
    /// Software buffering Soniclaw's duplex bridge adds (frames). A lower bound
    /// on the round trip, used until the latency is calibrated.
    pub bridge_prefill: usize,
}

impl Default for Audio {
    fn default() -> Self {
        Self::new()
    }
}

impl Audio {
    pub fn new() -> Self {
        Self {
            host: None,
            ui: NoteSink::None,
            midi: Arc::new(Mutex::new(NoteSink::None)),
            midi_conn: None,
            midi_port: None,
            status: String::new(),
            live: false,
            duplex: false,
            sample_rate: 48_000,
            choice: DeviceChoice {
                sample_rate: 48_000,
                ..Default::default()
            },
            telemetry: None,
            bridge_prefill: 0,
        }
    }

    pub fn output_devices() -> Vec<String> {
        OutputHost::devices().unwrap_or_default()
    }
    pub fn input_devices() -> Vec<String> {
        DeviceCatalog::enumerate()
            .map(|c| c.inputs.into_iter().map(|d| d.name).collect())
            .unwrap_or_default()
    }
    pub fn midi_ports() -> Vec<String> {
        soniclaw::midi::native::input_ports().unwrap_or_default()
    }

    /// Start audio with `choice`. Builds the engine for the rate the device
    /// will actually run at, so it may build twice. Returns the controller.
    pub fn start(&mut self, choice: DeviceChoice, allow_live: bool) -> Controller {
        self.stop();
        self.choice = choice.clone();
        let mut rate = choice.sample_rate.max(8_000);
        if allow_live {
            if choice.input.is_some() {
                let (ctrl, engine) = Controller::new(rate as f64);
                match self.start_duplex(engine, &choice, rate) {
                    Ok(()) => {
                        ctrl.shared.input_active.store(true, Ordering::Relaxed);
                        self.sample_rate = rate;
                        return ctrl;
                    }
                    Err(e) => {
                        self.status = format!("Input/output failed ({e}); trying output only")
                    }
                }
            }
            for _ in 0..2 {
                let (ctrl, engine) = Controller::new(rate as f64);
                let device = choice
                    .output
                    .as_ref()
                    .and_then(|n| Self::output_devices().iter().position(|d| d == n));
                match self.start_output(engine, device) {
                    Ok(actual) if actual == rate => {
                        self.sample_rate = rate;
                        return ctrl;
                    }
                    Ok(actual) => {
                        // device runs at another rate: rebuild for it
                        self.stop();
                        rate = actual;
                    }
                    Err(e) => {
                        self.status = format!("No audio output ({e}) — preview mode");
                        break;
                    }
                }
            }
        } else {
            self.status = "Preview mode (audio disabled)".into();
        }
        let rate = 48_000;
        let (ctrl, engine) = Controller::new(rate as f64);
        self.start_preview(engine, rate);
        self.sample_rate = rate;
        ctrl
    }

    fn wrap(engine: Engine) -> soniclaw::engine::Engine {
        let mut e = soniclaw::engine::Engine::default();
        e.push(engine);
        e
    }

    fn start_output(&mut self, engine: Engine, device: Option<usize>) -> Result<u32, String> {
        let telemetry = Arc::new(Telemetry::default());
        let (ui_tx, ui_rx) = event_channel(512, telemetry.clone());
        let (midi_tx, midi_rx) = event_channel(1024, telemetry.clone());
        let host = OutputHost::start(
            Self::wrap(engine),
            device,
            MAX_BLOCK,
            vec![ui_rx, midi_rx],
            telemetry.clone(),
        )
        .map_err(|e| e.to_string())?;
        let rate = host.spec.sample_rate as u32;
        self.status = format!("{} · {} Hz", host.device_name, rate);
        self.host = Some(Host::Output(host));
        self.ui = NoteSink::Live(ui_tx);
        *self.midi.lock().unwrap_or_else(|e| e.into_inner()) = NoteSink::Live(midi_tx);
        self.live = true;
        self.duplex = false;
        self.telemetry = Some(telemetry);
        Ok(rate)
    }

    fn start_duplex(
        &mut self,
        engine: Engine,
        choice: &DeviceChoice,
        rate: u32,
    ) -> Result<(), String> {
        let telemetry = Arc::new(Telemetry::default());
        let (ui_tx, ui_rx) = event_channel(512, telemetry.clone());
        let (midi_tx, midi_rx) = event_channel(1024, telemetry.clone());
        let controls = Arc::new(SessionControls::default());
        controls.monitor.store(true, Ordering::Relaxed);
        let options = DuplexOptions {
            input_device: choice.input.clone(),
            output_device: choice.output.clone(),
            input_channels: if choice.mono_input { [0, 0] } else { [0, 1] },
            output_channels: [0, 1],
            sample_rate: rate,
            max_internal_frames: MAX_BLOCK,
            ..Default::default()
        };
        let host = DuplexHost::start_with_events(
            Self::wrap(engine),
            &options,
            telemetry.clone(),
            controls,
            None,
            vec![ui_rx, midi_rx],
        )
        .map_err(|e| e.to_string())?;
        self.status = format!(
            "{} → {} · {} Hz",
            host.input_name.clone().unwrap_or_else(|| "input".into()),
            host.output_name,
            rate
        );
        self.bridge_prefill = host.bridge_prefill_frames;
        self.host = Some(Host::Duplex(host));
        self.ui = NoteSink::Live(ui_tx);
        *self.midi.lock().unwrap_or_else(|e| e.into_inner()) = NoteSink::Live(midi_tx);
        self.live = true;
        self.duplex = true;
        self.telemetry = Some(telemetry);
        Ok(())
    }

    fn start_preview(&mut self, engine: Engine, rate: u32) {
        let mut engine = Self::wrap(engine);
        let sr = rate as f64;
        if engine
            .prepare(ProcessSpec {
                sample_rate: sr,
                max_block_frames: MAX_BLOCK,
                channels: 2,
            })
            .is_err()
        {
            return;
        }
        let (ui_tx, mut ui_rx) = rtrb::RingBuffer::<MidiMessage>::new(512);
        let (midi_tx, mut midi_rx) = rtrb::RingBuffer::<MidiMessage>::new(1024);
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name("nebular-preview".into())
            .spawn(move || {
                let mut buf = vec![0.0f32; MAX_BLOCK * 2];
                let mut events: Vec<Event> = Vec::with_capacity(256);
                let block = Duration::from_secs_f64(MAX_BLOCK as f64 / sr);
                let mut next = Instant::now();
                while !s2.load(Ordering::Relaxed) {
                    events.clear();
                    while let Ok(m) = ui_rx.pop() {
                        events.push(Event {
                            frame: 0,
                            message: m,
                        });
                    }
                    while let Ok(m) = midi_rx.pop() {
                        events.push(Event {
                            frame: 0,
                            message: m,
                        });
                    }
                    events.truncate(256);
                    buf.fill(0.0);
                    let _ = engine.process(&mut buf, &events);
                    next += block;
                    let now = Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else {
                        next = now;
                    }
                }
            })
            .ok();
        self.ui = NoteSink::Preview(ui_tx);
        *self.midi.lock().unwrap_or_else(|e| e.into_inner()) = NoteSink::Preview(midi_tx);
        self.host = Some(Host::Preview(Preview { stop, thread }));
        self.live = false;
        self.duplex = false;
        if self.status.is_empty() {
            self.status = "Preview mode".into();
        }
    }

    pub fn stop(&mut self) {
        self.host = None;
        self.ui = NoteSink::None;
        *self.midi.lock().unwrap_or_else(|e| e.into_inner()) = NoteSink::None;
        self.live = false;
        self.duplex = false;
    }

    /// Connect a hardware MIDI input by name (None disconnects).
    pub fn connect_midi(&mut self, name: Option<String>) -> Result<(), String> {
        self.midi_conn = None;
        self.midi_port = None;
        let Some(name) = name else { return Ok(()) };
        let port = Self::midi_ports()
            .iter()
            .position(|p| *p == name)
            .ok_or_else(|| format!("MIDI input not found: {name}"))?;
        let sink = self.midi.clone();
        let conn = soniclaw::midi::native::connect_input(port, move |m| {
            // MIDI thread only; the audio thread never touches this lock
            if let Ok(mut s) = sink.lock() {
                s.send(m);
            }
        })
        .map_err(|e| e.to_string())?;
        self.midi_conn = Some(conn);
        self.midi_port = Some(name);
        Ok(())
    }

    pub fn note_on(&mut self, note: u8, velocity: u8) {
        self.ui.send(MidiMessage::NoteOn {
            channel: 0,
            note,
            velocity: velocity.clamp(1, 127),
        });
    }
    pub fn note_off(&mut self, note: u8) {
        self.ui.send(MidiMessage::NoteOff {
            channel: 0,
            note,
            velocity: 0,
        });
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop();
    }
}
