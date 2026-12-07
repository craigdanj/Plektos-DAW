//! The arrangement: ruler, track headers, clip lanes and automation lanes.

use super::*;
use crug::{
    ClipContent, Lane, Ruler, RulerEvent, Timeline, TimelineClip, TimelineEvent, TrackHeader,
};

pub const HEADER_W: f32 = 238.0;
const TRACK_H: f32 = 64.0;
const AUTO_H: f32 = 52.0;

fn fmt_volume(v: f32) -> String {
    AutoTarget::Volume.format(v)
}
fn fmt_pan_norm(v: f32) -> String {
    AutoTarget::Pan.format(v)
}
fn fmt_send(v: f32) -> String {
    AutoTarget::SendA.format(v)
}

/// What each timeline lane is.
#[derive(Clone, Copy, Debug)]
struct LaneInfo {
    track: u64,
    target: Option<AutoTarget>,
}

impl App {
    pub(super) fn arrangement(&mut self, ui: &mut Ui) {
        let playhead = self.position_beats();
        if self.follow && self.ctrl.playing() {
            let w = (ui.available_width() - HEADER_W).max(100.0);
            self.view.follow(playhead, w);
        }
        self.view.beats_per_bar = self.project.beats_per_bar;

        // ---- ruler row
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(
                Vec2::new(HEADER_W, 34.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(Vec2::new(HEADER_W, 34.0));
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.add_space(6.0);
                    let r = ui.add(
                        IconButton::new(Icon::Plus)
                            .diameter(26.0)
                            .tooltip("Add track"),
                    );
                    egui::Popup::menu(&r).show(|ui| {
                        if ui.button("Synth track").clicked() {
                            self.add_track(TrackKind::Instrument, InstrumentKind::Synth);
                        }
                        if ui.button("Drum track").clicked() {
                            self.add_track(TrackKind::Instrument, InstrumentKind::Drums);
                        }
                        if ui.button("Sampler track").clicked() {
                            self.add_track(TrackKind::Instrument, InstrumentKind::Sampler);
                        }
                        if ui.button("Audio track").clicked() {
                            self.add_track(TrackKind::Audio, InstrumentKind::None);
                        }
                    });
                    if ui
                        .add(
                            IconButton::new(Icon::Undo)
                                .diameter(26.0)
                                .ghost()
                                .tooltip("Undo (Ctrl/⌘Z)"),
                        )
                        .clicked()
                    {
                        self.undo();
                    }
                    if ui
                        .add(
                            IconButton::new(Icon::Redo)
                                .diameter(26.0)
                                .ghost()
                                .tooltip("Redo (Ctrl/⌘⇧Z)"),
                        )
                        .clicked()
                    {
                        self.redo();
                    }
                    if ui
                        .add(
                            IconButton::new(Icon::Minus)
                                .diameter(22.0)
                                .ghost()
                                .tooltip("Zoom out (−)"),
                        )
                        .clicked()
                    {
                        self.view.px_per_beat =
                            (self.view.px_per_beat / 1.3).max(TimelineView::MIN_ZOOM);
                    }
                    if ui
                        .add(
                            IconButton::new(Icon::Plus)
                                .diameter(22.0)
                                .ghost()
                                .tooltip("Zoom in (+)"),
                        )
                        .clicked()
                    {
                        self.view.px_per_beat =
                            (self.view.px_per_beat * 1.3).min(TimelineView::MAX_ZOOM);
                    }
                    ui.label(
                        RichText::new(bbt(playhead, self.project.beats_per_bar))
                            .monospace()
                            .size(11.0)
                            .weak(),
                    );
                },
            );
            let markers: Vec<(f32, &str)> = self
                .project
                .markers
                .iter()
                .map(|m| (m.beat, m.name.as_str()))
                .collect();
            let loop_on = self.project.loop_on;
            let mut range = self.project.loop_range;
            let (_, ev) = Ruler::new(&mut self.view)
                .playhead(playhead)
                .loop_range(&mut range, loop_on)
                .markers(&markers)
                .show(ui);
            self.project.loop_range = range;
            match ev {
                Some(RulerEvent::Seek(b)) => self.locate(b),
                Some(RulerEvent::ToggleLoop) => self.project.loop_on = !self.project.loop_on,
                Some(RulerEvent::LoopChanged) => self.project.loop_on = true,
                None => {}
            }
        });

        // ---- headers + timeline
        egui::ScrollArea::vertical()
            .id_salt("arrange")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    ui.vertical(|ui| {
                        ui.set_width(HEADER_W);
                        self.track_headers(ui);
                    });
                    self.timeline(ui, playhead);
                });
            });
    }

    fn track_headers(&mut self, ui: &mut Ui) {
        let mut select = None;
        let mut menu_for = None;
        let mut remove_lane = None;
        let mut add_lane = None;
        for t in self.project.tracks.iter_mut() {
            let level = self.meters.get(&t.id).map_or(0.0, |m| m[0].max(m[1]));
            let level = ((lin_db(level) + 60.0) / 60.0).clamp(0.0, 1.0);
            let icon = match (t.kind, t.instrument.kind) {
                (TrackKind::Audio, _) => Icon::Waveform,
                (_, InstrumentKind::Drums) => Icon::Drum,
                (_, InstrumentKind::Sampler) => Icon::Waveform,
                _ => Icon::Keys,
            };
            let was_auto = t.show_automation;
            let r = TrackHeader::new(&mut t.name, &mut t.mute, &mut t.solo)
                .color(color(t.color))
                .icon(icon)
                .arm(&mut t.arm)
                .automation(&mut t.show_automation)
                .volume(&mut t.volume_db)
                .level(level)
                .selected(self.selected_track == Some(t.id))
                .size(Vec2::new(HEADER_W, TRACK_H))
                .show(ui);
            if t.show_automation && !was_auto && t.automation.is_empty() {
                let v = AutoTarget::Volume.normalised(t);
                t.lane_mut(AutoTarget::Volume).points = vec![AutoPoint {
                    beat: 0.0,
                    value: v,
                }];
            }
            if r.clicked {
                select = Some(t.id);
            }
            r.response.context_menu(|ui| {
                menu_for = Some(t.id);
                track_menu(ui, t);
            });
            if t.show_automation {
                let n = t.automation.len();
                for (li, lane) in t.automation.iter().enumerate() {
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(HEADER_W, AUTO_H), egui::Sense::hover());
                    let p = ui.painter_at(rect);
                    let pal = crug::theme(ui.ctx()).palette;
                    p.rect_filled(rect, 0.0, crug::paint::shade(pal.module, -0.08));
                    p.rect_filled(
                        egui::Rect::from_min_size(rect.min, Vec2::new(5.0, rect.height())),
                        0.0,
                        crug::paint::alpha(color(t.color), 0.5),
                    );
                    p.line_segment(
                        [rect.left_bottom(), rect.right_bottom()],
                        egui::Stroke::new(1.0, pal.grid),
                    );
                    crug::icons::paint_icon(
                        &p,
                        Icon::Automation,
                        egui::Rect::from_center_size(
                            rect.left_center() + Vec2::new(22.0, 0.0),
                            Vec2::splat(14.0),
                        ),
                        Accent::GREEN,
                    );
                    p.text(
                        rect.left_center() + Vec2::new(36.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        lane.target.name(),
                        egui::FontId::proportional(12.0),
                        pal.text,
                    );
                    let br = egui::Rect::from_center_size(
                        rect.right_center() - Vec2::new(18.0, 0.0),
                        Vec2::splat(20.0),
                    );
                    if ui
                        .put(
                            br,
                            IconButton::new(Icon::Close)
                                .diameter(18.0)
                                .ghost()
                                .tooltip("Remove lane"),
                        )
                        .clicked()
                    {
                        remove_lane = Some((t.id, lane.target));
                    }
                    if li + 1 == n {
                        let missing: Vec<AutoTarget> = AutoTarget::ALL
                            .into_iter()
                            .filter(|a| t.lane(*a).is_none())
                            .collect();
                        if !missing.is_empty() {
                            let ar = egui::Rect::from_center_size(
                                rect.right_center() - Vec2::new(42.0, 0.0),
                                Vec2::splat(20.0),
                            );
                            let resp = ui.put(
                                ar,
                                IconButton::new(Icon::Plus)
                                    .diameter(18.0)
                                    .ghost()
                                    .tooltip("Add automation lane"),
                            );
                            egui::Popup::menu(&resp).show(|ui| {
                                for a in missing {
                                    if ui.button(a.name()).clicked() {
                                        add_lane = Some((t.id, a));
                                    }
                                }
                            });
                        }
                    }
                }
            }
        }
        // spare space below the tracks: right-click / double-click to add
        let rest = ui
            .allocate_exact_size(
                Vec2::new(HEADER_W, 80.0f32.max(ui.available_height())),
                egui::Sense::click(),
            )
            .1;
        if rest.double_clicked() {
            self.add_track(TrackKind::Instrument, InstrumentKind::Synth);
        }
        rest.context_menu(|ui| {
            if ui.button("Add synth track").clicked() {
                self.add_track(TrackKind::Instrument, InstrumentKind::Synth);
            }
            if ui.button("Add drum track").clicked() {
                self.add_track(TrackKind::Instrument, InstrumentKind::Drums);
            }
            if ui.button("Add audio track").clicked() {
                self.add_track(TrackKind::Audio, InstrumentKind::None);
            }
        });
        if let Some(id) = select {
            self.select_track(id);
        }
        if let Some((id, target)) = remove_lane {
            if let Some(t) = self.project.track_mut(id) {
                t.automation.retain(|l| l.target != target);
                if t.automation.is_empty() {
                    t.show_automation = false;
                }
            }
            self.history.label("Remove automation");
        }
        if let Some((id, target)) = add_lane {
            if let Some(t) = self.project.track_mut(id) {
                let v = target.normalised(t);
                t.lane_mut(target).points = vec![AutoPoint {
                    beat: 0.0,
                    value: v,
                }];
            }
        }
        if let Some(id) = menu_for {
            self.apply_track_menu(id);
        }
    }

    fn apply_track_menu(&mut self, id: u64) {
        let action = TRACK_ACTION.with(|a| a.take());
        match action {
            Some(TrackAction::Delete) => self.delete_track(id),
            Some(TrackAction::Duplicate) => self.duplicate_track(id),
            Some(TrackAction::MoveUp) | Some(TrackAction::MoveDown) => {
                if let Some(i) = self.track_index(id) {
                    let j = if action == Some(TrackAction::MoveUp) {
                        i.checked_sub(1)
                    } else {
                        Some(i + 1).filter(|j| *j < self.project.tracks.len())
                    };
                    if let Some(j) = j {
                        self.project.tracks.swap(i, j);
                        self.history.label("Move track");
                    }
                }
            }
            Some(TrackAction::Instrument(k)) => {
                if let Some(t) = self.project.track_mut(id) {
                    if t.kind == TrackKind::Instrument {
                        t.instrument = Instrument::new(k);
                        if k == InstrumentKind::Sampler {
                            t.instrument.sample = Some(
                                settings::home()
                                    .join("demo")
                                    .join("demo-texture.wav")
                                    .to_string_lossy()
                                    .into_owned(),
                            );
                        }
                    }
                }
                self.history.label("Change instrument");
                self.device = Some(DeviceTarget::Track(id));
                self.tab = Tab::Device;
            }
            Some(TrackAction::Color(c)) => {
                if let Some(t) = self.project.track_mut(id) {
                    t.color = c;
                }
            }
            Some(TrackAction::Import) => {
                let b = self.position_beats();
                self.import_audio(Some(id), b);
            }
            None => {}
        }
    }

    fn timeline(&mut self, ui: &mut Ui, playhead: f32) {
        let spb = self.project.seconds_per_beat() as f32;
        let sr = self.ctrl.sample_rate as f32;
        // MIDI previews (crug's note type)
        let previews: HashMap<u64, Vec<crug::Note>> = self
            .project
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter_map(|c| match &c.data {
                ClipData::Midi { notes } => Some((
                    c.id,
                    notes
                        .iter()
                        .map(|n| crug::Note {
                            key: n.key,
                            start: n.start,
                            len: n.len,
                            velocity: n.velocity,
                        })
                        .collect(),
                )),
                _ => None,
            })
            .collect();
        let fmts: [fn(f32) -> String; 4] = [fmt_volume, fmt_pan_norm, fmt_send, fmt_send];
        let recording = self
            .rec
            .as_ref()
            .filter(|_| self.record_enabled)
            .map(|r| (r.midi_track.or(r.audio_track), self.ctrl.position()));
        let fpb = self.frames_per_beat();
        let rec_start = self
            .rec
            .as_ref()
            .and_then(|r| r.audio_start.or_else(|| r.notes.first().map(|n| n.0)));

        let tool = self.tool;
        let loop_r = self.project_loop();
        let (response, events, info) = {
            let pool = &self.pool;
            let selected = &self.selected;
            let sel_track = self.selected_track;
            let mut lanes: Vec<Lane> = Vec::new();
            let mut info: Vec<LaneInfo> = Vec::new();
            let mut clips: Vec<TimelineClip> = Vec::new();
            for t in self.project.tracks.iter_mut() {
                let Track {
                    id,
                    clips: tclips,
                    automation,
                    show_automation,
                    color: tc,
                    ..
                } = t;
                let lane_idx = lanes.len();
                let col = color(*tc);
                lanes.push(Lane::clips(TRACK_H, col).selected(sel_track == Some(*id)));
                info.push(LaneInfo {
                    track: *id,
                    target: None,
                });
                for c in tclips.iter() {
                    let content = match &c.data {
                        ClipData::Midi { .. } => previews
                            .get(&c.id)
                            .map_or(ClipContent::None, |n| ClipContent::Notes(n)),
                        ClipData::Audio { source, offset, .. } => match pool.get(source) {
                            Some(m) => ClipContent::Peaks {
                                peaks: &m.peaks,
                                beats_per_peak: crate::media::PEAK_FRAMES as f32 / sr / spb,
                                offset: *offset as f32 / spb,
                            },
                            None => ClipContent::None,
                        },
                    };
                    clips.push(TimelineClip {
                        id: c.id,
                        lane: lane_idx,
                        start: c.start,
                        len: c.len,
                        name: &c.name,
                        color: col,
                        muted: c.muted,
                        selected: selected.contains(&c.id),
                        content,
                    });
                }
                if *show_automation {
                    for lane in automation.iter_mut() {
                        let target = lane.target;
                        let pts: &mut Vec<crug::AutoPoint> = &mut lane.points;
                        lanes.push(
                            Lane::automation(AUTO_H, pts, target.name(), Accent::GREEN, 0.5)
                                .format(&fmts[target.index()]),
                        );
                        info.push(LaneInfo {
                            track: *id,
                            target: Some(target),
                        });
                    }
                }
            }
            let mut tl = Timeline::new(&mut self.view, &mut lanes, &clips)
                .playhead(playhead)
                .tool(tool)
                .loop_range(loop_r);
            if let (Some((Some(track), now)), Some(start)) = (recording, rec_start) {
                if let Some(li) = info
                    .iter()
                    .position(|l| l.track == track && l.target.is_none())
                {
                    tl = tl.recording(li, (start as f64 / fpb) as f32, (now as f64 / fpb) as f32);
                }
            }
            let (response, events) = tl.show(ui);
            (response, events, info)
        };
        self.apply_timeline(&events, &info);
        let ctx_target = self.context;
        response.context_menu(|ui| self.timeline_menu(ui, ctx_target, &info));
    }

    fn project_loop(&self) -> Option<(f32, f32)> {
        self.project.loop_on.then_some(self.project.loop_range)
    }

    fn apply_timeline(&mut self, events: &[TimelineEvent], info: &[LaneInfo]) {
        let spb = self.project.seconds_per_beat();
        for e in events {
            match *e {
                TimelineEvent::Select { id, additive } => {
                    if additive {
                        if let Some(i) = self.selected.iter().position(|c| *c == id) {
                            self.selected.remove(i);
                        } else {
                            self.selected.push(id);
                        }
                    } else if !self.selected.contains(&id) || self.selected.len() > 1 {
                        self.selected = vec![id];
                    }
                    self.editor_clip = Some(id);
                }
                TimelineEvent::ClearSelection => self.selected.clear(),
                TimelineEvent::Move { id, start, lane } => {
                    let Some(dest) = info
                        .get(lane)
                        .filter(|l| l.target.is_none())
                        .map(|l| l.track)
                    else {
                        continue;
                    };
                    let Some((ti, ci)) = self.project.find_clip(id) else {
                        continue;
                    };
                    let midi = self.project.tracks[ti].clips[ci].is_midi();
                    self.project.tracks[ti].clips[ci].start = start.max(0.0);
                    let compatible = self
                        .project
                        .track(dest)
                        .is_some_and(|t| (t.kind == TrackKind::Instrument) == midi);
                    if compatible && self.project.tracks[ti].id != dest {
                        let c = self.project.tracks[ti].clips.remove(ci);
                        if let Some(t) = self.project.track_mut(dest) {
                            t.clips.push(c);
                        }
                    }
                    self.history.label("Move clips");
                }
                TimelineEvent::Resize { id, start, len } => {
                    if let Some(c) = self.project.clip_mut(id) {
                        let delta = start - c.start;
                        match &mut c.data {
                            ClipData::Audio { offset, .. } => {
                                let new_off = *offset + delta as f64 * spb;
                                if new_off < 0.0 {
                                    // can't start before the file: clamp the trim
                                    let fix = (-new_off / spb) as f32;
                                    *offset = 0.0;
                                    c.start = start + fix;
                                    c.len = (len - fix).max(0.1);
                                    continue;
                                }
                                *offset = new_off;
                            }
                            ClipData::Midi { notes } => {
                                if delta != 0.0 {
                                    for n in notes.iter_mut() {
                                        n.start -= delta;
                                    }
                                    notes.retain(|n| n.start + n.len > 0.0);
                                }
                            }
                        }
                        c.start = start;
                        c.len = len;
                    }
                    self.history.label("Resize clip");
                }
                TimelineEvent::Duplicate { id } => {
                    self.duplicate_clip(id, true);
                    self.history.label("Duplicate clips");
                }
                TimelineEvent::Create { lane, start, len } => {
                    if let Some(l) = info.get(lane).filter(|l| l.target.is_none()) {
                        let tid = l.track;
                        self.select_track(tid);
                        if self
                            .project
                            .track(tid)
                            .is_some_and(|t| t.kind == TrackKind::Instrument)
                        {
                            self.new_midi_clip(tid, start, len);
                        } else {
                            self.import_audio(Some(tid), start);
                        }
                    }
                }
                TimelineEvent::Open { id } => {
                    self.editor_clip = Some(id);
                    self.tab = Tab::Editor;
                }
                TimelineEvent::Split { id, beat } => self.split_clip(id, beat),
                TimelineEvent::LaneClicked { lane } => {
                    if let Some(l) = info.get(lane) {
                        self.select_track(l.track);
                    }
                }
                TimelineEvent::Automation { .. } => self.history.label("Edit automation"),
                TimelineEvent::Context { lane, clip, beat } => {
                    self.context = Some((lane, clip, beat));
                    if let Some(c) = clip {
                        if !self.selected.contains(&c) {
                            self.selected = vec![c];
                        }
                    }
                }
                TimelineEvent::DragFinished => {}
            }
        }
    }

    fn timeline_menu(
        &mut self,
        ui: &mut Ui,
        target: Option<(Option<usize>, Option<u64>, f32)>,
        info: &[LaneInfo],
    ) {
        let Some((lane, clip, beat)) = target else {
            ui.close();
            return;
        };
        let track = lane.and_then(|l| info.get(l)).map(|l| l.track);
        if let Some(id) = clip {
            let is_midi = self.project.clip(id).is_some_and(|c| c.is_midi());
            let muted = self.project.clip(id).is_some_and(|c| c.muted);
            if ui.button("Open in editor").clicked() {
                self.editor_clip = Some(id);
                self.tab = Tab::Editor;
            }
            if ui.button(if muted { "Unmute" } else { "Mute" }).clicked() {
                for c in self.selected.clone() {
                    if let Some(c) = self.project.clip_mut(c) {
                        c.muted = !muted;
                    }
                }
            }
            if ui.button("Duplicate").clicked() {
                self.duplicate_selected();
            }
            if ui.button("Split here").clicked() {
                let b = self.view.snap(beat);
                self.split_clip(id, b);
            }
            if ui.button("Copy").clicked() {
                self.copy_selected();
            }
            if is_midi && ui.button("Quantize to grid").clicked() {
                let q = if self.view.snap > 0.0 {
                    self.view.snap.min(1.0)
                } else {
                    0.25
                };
                if let Some(ClipData::Midi { notes }) =
                    self.project.clip_mut(id).map(|c| &mut c.data)
                {
                    for n in notes.iter_mut() {
                        n.start = (n.start / q).round() * q;
                    }
                }
                self.history.label("Quantize");
            }
            ui.separator();
            if ui.button("Delete").clicked() {
                self.delete_selected_clips();
            }
        } else if let Some(tid) = track {
            let is_inst = self
                .project
                .track(tid)
                .is_some_and(|t| t.kind == TrackKind::Instrument);
            let b = self.view.snap_floor(beat).max(0.0);
            if is_inst && ui.button("New MIDI clip here").clicked() {
                let bar = self.project.beats_per_bar as f32;
                self.new_midi_clip(tid, (b / bar).floor() * bar, bar);
            }
            if !is_inst && ui.button("Import audio here…").clicked() {
                self.import_audio(Some(tid), b);
            }
            if ui
                .add_enabled(!self.clipboard.is_empty(), egui::Button::new("Paste here"))
                .clicked()
            {
                self.paste(Some(tid), b);
            }
            if ui.button("Move playhead here").clicked() {
                self.locate(b);
            }
            if ui.button("Add marker").clicked() {
                let n = self.project.markers.len() + 1;
                self.project.markers.push(crate::project::Marker {
                    beat: b,
                    name: format!("M{n}"),
                });
            }
        } else {
            ui.close();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TrackAction {
    Delete,
    Duplicate,
    MoveUp,
    MoveDown,
    Instrument(InstrumentKind),
    Color([u8; 3]),
    Import,
}

thread_local! {
    static TRACK_ACTION: std::cell::Cell<Option<TrackAction>> = const { std::cell::Cell::new(None) };
}

fn track_menu(ui: &mut Ui, t: &mut Track) {
    let act = |a: TrackAction| TRACK_ACTION.with(|c| c.set(Some(a)));
    ui.label(RichText::new(&t.name).strong());
    ui.separator();
    if t.kind == TrackKind::Instrument {
        ui.menu_button("Instrument", |ui| {
            for k in [
                InstrumentKind::Synth,
                InstrumentKind::Drums,
                InstrumentKind::Sampler,
            ] {
                if ui
                    .selectable_label(t.instrument.kind == k, k.name())
                    .clicked()
                {
                    act(TrackAction::Instrument(k));
                }
            }
        });
    } else if ui.button("Import audio…").clicked() {
        act(TrackAction::Import);
    }
    ui.menu_button("Colour", |ui| {
        ui.horizontal_wrapped(|ui| {
            for c in COLORS {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::click());
                ui.painter().rect_filled(r, 3.0, color(c));
                if resp.clicked() {
                    act(TrackAction::Color(c));
                }
            }
        });
    });
    if t.kind == TrackKind::Audio {
        ui.checkbox(&mut t.monitor, "Monitor input when armed");
    }
    ui.separator();
    if ui.button("Move up").clicked() {
        act(TrackAction::MoveUp);
    }
    if ui.button("Move down").clicked() {
        act(TrackAction::MoveDown);
    }
    if ui.button("Duplicate").clicked() {
        act(TrackAction::Duplicate);
    }
    if ui.button("Delete").clicked() {
        act(TrackAction::Delete);
    }
}
