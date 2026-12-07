# Cadence

A native **DAW** (digital audio workstation). Audio runs on **Soniclaw**; every control is a **crug** widget.

![Arrangement and piano roll](docs/arrange.png)

New to Cadence? Read the **[User Guide](docs/USER_GUIDE.md)**.

## Run

Cadence sits next to its two libraries:

```
projects/
├── Soniclaw/
├── crug/
└── Cadence/      ← this folder
```

```bash
cargo run --release                          # opens the demo song (or your last project)
cargo run --release -- song.cadence          # open a project
cargo run --release -- --list-devices        # audio outputs, inputs and MIDI ports
cargo run --release -- --render mix.wav      # bounce the demo offline (24-bit), no hardware needed
cargo run --release -- --render mix.wav --project song.cadence
cargo run --release -- --no-audio            # preview mode: everything works, audio is discarded
cargo test                                   # engine tests (timing, loops, effects, no allocation)
```

Rust 1.100+ (the Soniclaw workspace's minimum). Linux needs the packages listed in Soniclaw's README (ALSA, X11/Wayland, GL).

If no audio output can be opened, Cadence runs in **preview mode**: the transport, meters and editing all work, but the audio is discarded. Choose devices in **File → Audio & MIDI settings**. Settings and the last project are remembered in `~/.cadence/settings.json`.

## What's in it

| Area | Features |
|---|---|
| **Arrangement** | Unlimited audio and instrument tracks; MIDI and audio clips; move (across tracks), trim either edge, split, duplicate (Alt-drag, ⌘D), copy/paste, mute, marquee select; pointer / pencil / scissors tools; snap from 1/16 to 2 bars; zoom and scroll; markers; loop range drawn on the ruler; follow playhead |
| **Instruments** | The synth and drum machine run 2× oversampled with band-limited oscillators. **Poly Synth** (2 oscillators saw/square/sine/triangle, sub, noise, 2-pole×2 state-variable low-pass with envelope and key tracking, amp and filter ADSR, LFO vibrato/filter, glide, 16 voices, presets), **Drum Machine** (8 synthesised voices: kick, snare, clap, closed/open hat with choke, two toms, crash; level/tune/decay/tone each, drive), **Sampler** (any WAV, Soniclaw's sampler, root note) |
| **Editors** | Piano roll with velocity lane, quantise and transpose; step sequencer for drum clips (with audition pads); audio clip view with gain and source offset |
| **Recording** | MIDI from a controller, the on-screen keyboard or the computer keyboard (QWERTY mode) into the armed or selected instrument track; audio from an input device onto armed audio tracks, with input monitoring, an input trim and a converter-clip indicator; takes are saved as 32-bit float WAVs and moved earlier by the measured round-trip latency (one-click loopback calibration) |
| **Mixer** | Channel strip per track (volume, pan, mute, solo, arm, two sends), two return buses (Reverb and Delay by default), master with limiter, VU, goniometer, correlation and spectrum |
| **Effects** | Insert chains on every track, return and the master: EQ (4-band parametric with a draggable response editor), Compressor (with transfer curve), Gate, Drive, Ladder Filter, Chorus, Phaser, Flanger, Delay, Reverb, Tremolo, Auto-Pan, Stereo Width, Transient Shaper, Limiter. Bypass, reorder, remove |
| **Automation** | Breakpoint lanes for volume, pan and both sends, drawn in the arrangement |
| **Project** | Save/open (`.cadence` JSON), undo/redo (200 steps; a drag counts as one step), metronome, tempo and tap tempo |
| **Export** | Mix or per-track stems, 16/24-bit (TPDF-dithered) or 32-bit float WAV at 44.1/48/96 kHz, whole song or loop range, with a reverb tail |

| Mixer | Devices |
|---|---|
| ![](docs/mixer.png) | ![](docs/devices.png) |

## How it's built

```
src/
├── project.rs        the song document (tracks, clips, notes, mixer, automation) — saved as JSON
├── params.rs         instrument/EQ parameter tables; effect tables read from Soniclaw
├── engine/
│   ├── mod.rs        real-time engine: sequencer, audio clips, mixer, sends, master, metronome
│   ├── control.rs    UI-side controller: builds snapshots and processors, mirrors live controls
│   ├── instruments.rs poly synth, drum machine, sampler
│   ├── fx.rs         insert chains (Soniclaw AutomatedEffect + Cadence EQ)
│   └── shared.rs     atomics shared with the audio thread
├── audio.rs          Soniclaw OutputHost / DuplexHost / preview thread, MIDI input
├── media.rs          WAV decoding and resampling (Soniclaw io + resampler), peak overviews
├── render.rs         offline bounce and stems, WAV writing
├── demo.rs           the demo song
└── ui/               the window: arrangement, editor, mixer, devices, dialogs (all crug)
```

**Threading.** The UI owns the `Project`. When its structure changes (clips, notes, tracks, automation, tempo), `engine::control::Controller` builds an immutable `Song` snapshot — note events and clip placements in frames — plus any new instruments or insert chains, prepares them on the UI thread and sends them to the audio thread through a lock-free queue. The audio thread swaps them in and returns the old ones through a second queue, so nothing is freed there. Faders, pans, sends and every instrument/effect knob are atomics written each frame. A test (`audio_thread_does_not_allocate`) runs the whole demo — synths, drums, an audio clip, inserts, sends, automation, metronome, loop — and live edits being swapped in, and checks the audio thread makes **zero heap allocations**.

**Soniclaw** provides the device hosts (output and duplex), MIDI input, the event queues, the oscillators and ADSRs inside the synth, the sampler, every insert effect except the EQ (`AutomatedEffect`), WAV reading and sample-rate conversion, and the FFT behind the spectrum.

**crug** provides every control. Cadence needed widgets crug didn't have, so they were added to crug: `Ruler`, `Timeline` (clip + automation lanes), `TrackHeader`, `VelocityLane`, `TimelineView`, `ChannelStrip::inline_sends`, a compact `Selector`, and 13 icons. See crug's changelog and its **Arrange** showcase page.

## Limits

- One tempo and time signature per project (no tempo map).
- Audio clips play at their recorded speed: changing the tempo moves them but doesn't stretch them.
- No third-party plugin hosting in this version (Soniclaw has CLAP/VST3 hosting crates; wiring them in is the natural next step).
- Instrument and effect parameters can't be automated yet (volume, pan and sends can).
- Audio input/output with real hardware and MIDI controllers was not tested in the environment this was built in; the engine, calibration and take alignment were verified offline, including through a simulated loopback cable.
- Until you calibrate, recording latency compensation covers only Soniclaw's software buffering, not the interface's own converters and driver buffers.
