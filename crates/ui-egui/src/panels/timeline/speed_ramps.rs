// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Speed curves for selected video clips. The timeline and Effect Controls edit the same keys.

use egui::{Id, Rect, Sense, Stroke, pos2};
use lantern_film_project::{Sequence, TrackKind};
use lantern_film_time::Tick;
use serde_json::json;

use super::Layout;
use crate::{LanternFilmApp, panels::effect_controls, state::Tool};

pub(super) fn show(app: &mut LanternFilmApp, ui: &mut egui::Ui, seq: &Sequence, layout: &Layout, video: Rect) {
    let selection = app.session.state.selection.clone();
    let rate = seq.settings.frame_rate;
    let mut actions = Vec::new();
    for clip in selection {
        let Some((track, it)) = seq.find_item(clip) else { continue };
        let Some(row) = layout.rows.iter().find(|r| r.track == track && r.kind == TrackKind::Video) else { continue };
        let Some(idx) = it.effects.iter().position(|e| e.effect == "time_remap") else { continue };
        let effect = &it.effects[idx];
        let Some(param) = effect.param("speed") else { continue };
        let Some(def) = effect.def().and_then(|d| d.param("speed")) else { continue };
        let area = Rect::from_min_max(
            pos2(layout.x_of(it.start), row.rect.min.y + 17.0),
            pos2(layout.x_of(it.end()), row.rect.max.y - 4.0),
        );
        let visible = area.intersect(video).intersect(layout.content);
        if !visible.is_positive() || area.height() < 5.0 || it.duration < rate.frame_duration() {
            continue;
        }

        let hi = param.keyframes.iter().filter_map(|k| k.value.as_f64()).fold(param.value.as_f64().unwrap_or(100.0).max(500.0), f64::max).min(10_000.0);
        let speed_at_x = |x| param.scalar_at(it.time_remap_key_time(layout.tick_at(x))).max(0.0).min(hi);
        let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(visible));
        let samples = if param.is_animated() { (visible.width() / 2.0).ceil() as usize } else { 1 };
        let samples = samples.clamp(1, 4096);
        let points: Vec<_> = (0..=samples)
            .map(|i| {
                let x = visible.min.x + visible.width() * i as f32 / samples as f32;
                pos2(x, area.bottom() - area.height() * (speed_at_x(x) / hi) as f32)
            })
            .collect();
        let color = if effect.enabled { app.tokens.hot_text } else { app.tokens.text_faint };
        painter.add(egui::Shape::line(points, Stroke::new(1.5, color)));

        if seq.track(track).is_none_or(|t| t.locked) || !effect.enabled || app.ui.tool != Tool::Selection {
            continue;
        }
        // Keep the clip's trim handles available at both edges.
        let edge = super::super::timeline_hit::EDGE_PX;
        let band = area.shrink2(egui::vec2(edge, 0.0)).intersect(visible);
        if band.is_positive() {
            let response = ui.interact(band, Id::unique(("timeline-speed-curve", clip.0)), Sense::click());
            app.auto.add(&format!("timeline.clip.{}.speedRamp", clip.0), band, tl!("Time Remapping"));
            if response.double_clicked()
                && let Some(pos) = response.interact_pointer_pos()
            {
                let last_frame = rate.snap(it.end() - Tick(1)).max(it.start);
                let time = rate.snap_nearest(layout.tick_at(pos.x)).clamp(it.start, last_frame);
                let value = (hi * f64::from((area.bottom() - pos.y) / area.height())).clamp(1.0, hi);
                actions.push((
                    "effects.setParam".into(),
                    json!({"clip":clip.0, "effect":idx, "param":"speed", "time":time.0, "value":value, "keyframe":true}),
                ));
            }
        }
        let mut keys = ui.new_child(egui::UiBuilder::new());
        keys.set_clip_rect(painter.clip_rect());
        effect_controls::draw_graph_keyframes(app, &mut keys, &painter, clip, idx, None, def, param, it, &area, 0.0, hi, area, true, &mut actions);
    }
    effect_controls::run(app, ui.ctx(), actions);
}
