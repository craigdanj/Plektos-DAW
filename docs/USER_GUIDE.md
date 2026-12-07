# Plektos user guide

## The window

| Area | What it's for |
|---|---|
| **Transport** (top) | Rewind, stop, play, record, forward, loop, metronome; position (bar.beat.tick); tempo and tap tempo; arrangement tools (pointer, pencil, scissors); snap; FOLLOW (keep the playhead on screen); QWERTY (play notes from the computer keyboard); master meter, clock and CPU load |
| **Browser** (left) | Add tracks, load synth presets onto the selected synth track, add effects to the track shown in Devices, import audio |
| **Arrangement** (centre) | Ruler with loop range and markers, track headers, clip lanes and automation lanes |
| **Lower panel** | **Editor** (the selected clip), **Mixer**, **Devices** (instrument and effects of the selected track, return or master). Drag its top edge to resize. Tab cycles between them |

## Tracks

Add tracks with the **+** above the track headers, the **Track** menu, the browser, or by double-clicking the empty space under the headers.

* **Instrument tracks** play MIDI clips through a Poly Synth, Drum Machine or Sampler. Change the instrument from the track's right-click menu.
* **Audio tracks** play WAV clips and record from an audio input.

Each header has **M**ute, **S**olo, **R**ecord-arm and **A**utomation latches, a volume slider and a meter. Double-click the name to rename. Right-click for colour, instrument, move up/down, duplicate and delete. Click a header to select the track: the selected track receives live MIDI and is shown in Devices.

## Clips

| Do this | To |
|---|---|
| Double-click an empty lane | Create a one-bar MIDI clip (instrument track) or import audio there (audio track) |
| Pencil tool, click or drag in a lane | Draw a clip |
| Drag a clip | Move it; drag up or down onto another track of the same kind |
| Drag a clip's left or right edge | Trim or extend it (audio clips keep their place in the file) |
| Alt/⌥-drag | Duplicate while moving |
| Alt/⌥-click, or the scissors tool | Split at the click |
| Drag on empty space | Marquee-select; Shift adds |
| Double-click a clip | Open it in the editor |
| Right-click | Clip menu: mute, duplicate, split here, copy, quantise, delete; or on empty space: new clip, import, paste, move playhead, add marker |

Keyboard: ⌘/Ctrl C, V (paste at the playhead onto the selected track), D (duplicate after itself), E (split the selection at the playhead), A (select all), Delete, M (mute).

Moves and trims follow the **snap** setting in the transport (Off, 1/16 … 2 bars).

## Editing MIDI

Select a MIDI clip and open **Editor**.

* **Piano roll**: double-click to add a note, double-click a note to delete it, drag to move, drag the right edge to resize, mouse wheel scrolls pitch. Delete removes the selected note.
* **Velocity lane** under the roll: drag across the stalks to draw velocities.
* Header: clip name, start, length, mute, grid, **QUANTIZE**, transpose (−OCT, −1, +1, +OCT), zoom.
* **Drum clips** open as a **step grid** (16th-note steps, one row per drum): click to toggle, drag to paint, scroll a step to change its velocity. Switch to **ROLL** for a piano-roll view. The pads below audition the kit.

## Editing audio

WAV files at another sample rate than the session are converted on import with Soniclaw's highest-quality resampler (residual distortion around −130 dB); large files take a moment longer to load.

Select an audio clip: the editor shows its waveform, clip gain and the offset into the source file. Trimming a clip's left edge moves the offset with it.

## Recording

**MIDI.** Arm an instrument track (**R**) or just select one, press record (or **R**) and play: from a MIDI controller (choose it in Audio & MIDI settings), the on-screen keyboard in Devices, or the computer keyboard with **QWERTY** on (A W S E D F T G Y H U J K O L P ; play notes; Z/X change octave). Pressing record starts playback. When you stop, the take becomes a clip covering whole bars.

**Audio.** Choose an **input device** in Audio & MIDI settings (this switches Plektos to input + output), arm an audio track and record. While an input device is open, the transport shows the **input meter**, a **TRIM** knob (±24 dB, applied before monitoring and recording; remembered between sessions) and a **CLIP** light. CLIP lights when the signal reaches full scale at your interface's converter — that distortion is already in the audio, so lower the gain on the interface itself, then click CLIP to reset it. Plektos also warns in the status bar if it happens during a take. Turn on *Monitor input when armed* in the track's right-click menu to hear yourself through the track's effects — use headphones. Takes are written to the project's `Audio` folder (or `~/.plektos/recordings` until the project is first saved, after which they are copied next to it).

**Latency compensation.** Sound takes time to leave your interface, reach you and come back through the input, so a raw take lands a few milliseconds late. Plektos moves every audio take earlier by that round trip. Measure it once per interface and sample rate: in **Audio & MIDI settings → Recording latency**, connect an output to an input with a cable (or hold the mic near a speaker at a low volume) and press **Calibrate**. Plektos plays six short clicks, finds them in the input and stores the result; you can fine-tune the offset by hand. Until you calibrate, Plektos compensates only for its own software buffering, and says so after each take. MIDI takes don't need compensation.

Recording works with the loop on: MIDI notes from every pass are kept.

## Mixer

Each track has two sends (A, B), pan, mute/solo/arm, a level fader with meters, and an **FX** button that opens its effects. Return A is a reverb and return B a delay by default; open their effects to change them. The master section has its fader, effects (a limiter by default), VU meter, goniometer, correlation meter, peak readout and spectrum.

## Devices

The **INST** view shows the instrument:

* **Poly Synth**: oscillator 1 and 2 waveforms, oscillator 2 pitch and fine tune, mix, sub, noise; cutoff, resonance, envelope amount, key tracking; amp and filter envelopes (drag the envelope curves or turn the knobs); LFO rate, vibrato, LFO → cutoff; glide, velocity sensitivity, level; presets.
* **Drum Machine**: level, tune, decay and tone for each of the eight voices; drive and level. Closed hat chokes open hat.
* **Sampler**: load a WAV, set the root note and level.

The **FX** view shows the insert chain. Each effect has a power button (bypass), arrows to reorder and × to remove; **+** adds one. The EQ has four bands: drag the dots for frequency and gain, scroll for Q, double-click to bypass a band; the band row picks each band's shape. The compressor's curve can be dragged too.

The on-screen keyboard at the bottom plays the selected instrument.

## Automation

Turn on a track's **A** latch to show its automation lanes (a Volume lane is created). In a lane: double-click to add a point, drag points, double-click a point to delete it. **+** on the last lane adds Pan, Send A or Send B; × removes a lane. While a lane has points it overrides the matching fader or knob.

## Loop, markers and the playhead

* Click or drag in the lower half of the ruler to move the playhead.
* Drag in the upper strip of the ruler to draw a loop; drag it to move it, drag its ends to resize it; double-click toggles looping (or press **L**).
* Add markers from the lane right-click menu.
* Enter/Home returns to the start; stop twice also returns to the start.

## Export

**File → Export mix / stems**: 16-bit, 24-bit or 32-bit float WAV at 44.1, 48 or 96 kHz, for the whole song or the loop range, with a 2.5 s tail for reverbs and delays. 16- and 24-bit files are dithered (TPDF), so fades and quiet passages stay clean; 32-bit float needs no dither. **Stems** writes one file per track (each soloed through the same returns and master).

From a terminal: `plektos --render mix.wav --project song.plektos`.

## Projects

Projects are `.plektos` files (JSON). Audio files are referenced by path; recordings live in an `Audio` folder next to the project. **⌘/Ctrl S** saves, **⇧⌘S** saves as, **⌘O** opens, **⌘N** starts a new project. The title bar shows • when there are unsaved changes. **File → Open recent → Demo song** reopens the demo.

## Shortcuts

| Key | Action |
|---|---|
| Space | Play / stop |
| Enter, Home | Return to start |
| R | Record |
| L | Loop on/off |
| 1 · 2 · 3 | Pointer · pencil · scissors |
| ⌘/Ctrl Z · ⇧⌘Z / ⌘Y | Undo · redo |
| ⌘/Ctrl C · V · D · E · A | Copy · paste · duplicate · split at playhead · select all |
| Delete / Backspace | Delete selected clips |
| M | Mute selected clips |
| + / − , ⌘/Ctrl + wheel | Zoom the arrangement |
| Shift + wheel | Scroll the arrangement |
| Tab | Editor → Mixer → Devices |

With QWERTY on, letter keys play notes, so R, L and M are not shortcuts.
