// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use super::HexColor;
use super::keyframe::temporal_eases;
use super::label::Label;
use super::sequence::bounded_time_range;
use super::{
    ClipId, Deserialize, EffectInstance, EssentialSound, GraphicMeta, Interpolation, ItemId, MarkerId, MixerStrip, MulticamSel, Param, ParamValue, Serialize,
    Tick, TimeRange, TrackId, TransitionId, graphic, mask,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MarkerKind {
    #[default]
    Comment,
    Chapter,
    Segmentation,
    WebLink,
    /// Markers ▸ Add Flash Cue Marker… (a cue point for interactive / Flash-style playback; kept
    /// for interchange). Schema v11.
    FlashCue,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    /// Optional web address, separate from notes and retained when changing marker kind.
    /// Opening is explicit and must pass `marker_web_url`, including for imported projects.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Optional user attribution. Empty in older projects; never inferred from the OS account.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    /// Exact sRGB marker color. None retains the existing preset and its display mapping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_color: Option<HexColor>,
    pub id: MarkerId,
    pub start: Tick,
    pub duration: Tick,
    pub name: String,
    pub comment: String,
    pub kind: MarkerKind,
    pub color: Label,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    #[default]
    Video,
    Audio,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioChannels {
    Mono,
    #[default]
    Stereo,
    Surround51,
    Adaptive,
}

/// A clip instance on a track.
fn is_zero_stream(stream: &usize) -> bool {
    *stream == 0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackItem {
    pub id: ClipId,
    pub item: ItemId,
    pub name: String,
    pub label: Label,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_label_color: Option<HexColor>,
    /// Timeline position (sequence ticks).
    pub start: Tick,
    /// Duration on the timeline.
    pub duration: Tick,
    /// Media time of the first frame shown.
    pub source_in: Tick,
    /// Playback speed (1.0 = 100%). Negative = reverse.
    pub speed: f64,
    #[serde(default)]
    pub reverse: bool,
    pub enabled: bool,
    /// Linked partner items (video ↔ audio of the same source).
    #[serde(default)]
    pub link: Option<u64>,
    #[serde(default)]
    pub group: Option<u64>,
    pub effects: Vec<EffectInstance>,
    #[serde(default)]
    pub markers: Vec<Marker>,
    /// Clip gain in dB (Audio Gain dialog), separate from the Volume effect.
    #[serde(default)]
    pub gain_db: f64,
    /// Frame hold: media time frozen (Frame Hold Options).
    #[serde(default)]
    pub frame_hold: Option<Tick>,
    /// Scale to frame size (Set to Frame Size / Scale to Frame Size).
    #[serde(default)]
    pub scale_to_frame: bool,
    /// Essential Sound audio type and settings (audio clips).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub essential: Option<EssentialSound>,
    /// Multi-camera clip (a nested multi-camera source sequence): enabled flag and angle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multicam: Option<MulticamSel>,
    /// Video Options ▸ Time Interpolation: how frames are made when the clip's speed is changed.
    #[serde(default, skip_serializing_if = "TimeInterpolation::is_default")]
    pub time_interpolation: TimeInterpolation,
    /// Speed/Duration ▸ Maintain Audio Pitch: at another speed the clip's audio is time-stretched
    /// and keeps its pitch, instead of being resampled (varispeed) and sounding higher or lower.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub maintain_pitch: bool,
    /// Frame Hold Options ▸ Hold Filters: effects are evaluated at the held frame's time instead
    /// of animating through the hold.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold_filters: bool,
    /// Video Options ▸ Field Options… (stored; Lantern Film renders progressive frames).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_options: Option<FieldOptions>,
    /// Audio clips: the source channels this clip plays (0-based; one = mono on both sides, two =
    /// left/right). Empty = the first two channels (mono sources on both sides).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_channels: Vec<u16>,
    /// Audio stream within the media container (0 = the primary stream).
    #[serde(default, skip_serializing_if = "is_zero_stream")]
    pub audio_stream: usize,
    /// Graphic clips: roll / crawl, responsive time and the template the graphic came from
    /// ([`GraphicMeta`]). Schema v12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphic: Option<Box<GraphicMeta>>,
}

/// Time interpolation for speed-changed clips (Clip ▸ Video Options ▸ Time Interpolation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TimeInterpolation {
    /// Show the nearest earlier source frame (repeats or drops frames).
    #[default]
    FrameSampling,
    /// Cross-fade the two source frames around the exact media time.
    FrameBlending,
    /// Motion-compensated in-between frames. Rendered as frame blending for now.
    OpticalFlow,
}

impl TimeInterpolation {
    pub const ALL: [TimeInterpolation; 3] = [TimeInterpolation::FrameSampling, TimeInterpolation::FrameBlending, TimeInterpolation::OpticalFlow];
    pub fn is_default(&self) -> bool {
        *self == TimeInterpolation::FrameSampling
    }
    pub fn name(self) -> &'static str {
        match self {
            TimeInterpolation::FrameSampling => "frameSampling",
            TimeInterpolation::FrameBlending => "frameBlending",
            TimeInterpolation::OpticalFlow => "opticalFlow",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            TimeInterpolation::FrameSampling => "Frame Sampling",
            TimeInterpolation::FrameBlending => "Frame Blending",
            TimeInterpolation::OpticalFlow => "Optical Flow",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(s) || t.label().eq_ignore_ascii_case(s))
    }
}

/// Field Options… (stored with the clip).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldOptions {
    pub reverse_field_dominance: bool,
    pub processing: FieldProcessing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FieldProcessing {
    #[default]
    None,
    AlwaysDeinterlace,
    FlickerRemoval,
}

impl TrackItem {
    pub fn end(&self) -> Tick {
        self.start + self.duration
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::new(self.start, self.duration)
    }
    /// The speed curve uses clip-relative timeline ticks, stored with the same origin as
    /// existing effect keyframes. It must not use the source time that the curve itself controls.
    pub fn time_remap_key_time(&self, timeline: Tick) -> Tick {
        self.source_in + (timeline - self.start)
    }

    pub fn timeline_at_time_remap_key(&self, key: Tick) -> Tick {
        self.start + (key - self.source_in)
    }

    /// The clip's intrinsic Time Remapping `"speed"` parameter (in percent, 100 = 1x), if enabled.
    pub fn time_remap_param(&self) -> Option<&Param> {
        self.effect("time_remap").filter(|e| e.enabled)?.param("speed")
    }
    /// Whether this clip has active variable/non-100% time remapping via its `"time_remap"` effect.
    pub fn has_time_remap(&self) -> bool {
        self.time_remap_param().is_some_and(|p| p.is_animated() || (p.value.as_f64().unwrap_or(100.0) - 100.0).abs() > 1e-9)
    }
    /// Instantaneous playback speed multiplier at timeline time `t` (always positive, clamped to 1%..=10000%).
    pub fn time_remap_speed_at(&self, t: Tick) -> f64 {
        let base = self.speed.abs();
        let Some(p) = self.time_remap_param() else { return base };
        let pct = p.scalar_at(self.time_remap_key_time(t));
        (base * (pct / 100.0)).clamp(0.01, 100.0)
    }
    /// Piecewise integral of the time-remapping speed curve from `0` to `rel` timeline ticks.
    /// Strictly monotonically increasing in `rel` because instantaneous speed is clamped to `[0.01, 100.0]`.
    pub fn remapped_source_offset(&self, rel: Tick) -> Tick {
        if rel == Tick::ZERO {
            return Tick::ZERO;
        }
        let Some(p) = self.time_remap_param() else {
            return Tick((rel.0 as f64 * self.speed.abs()).round() as i64);
        };
        let base = self.speed.abs();
        let area = if rel.0 > 0 {
            integrate_speed_range(p, self.source_in, base, 0, rel.0)
        } else {
            -integrate_speed_range(p, self.source_in, base, rel.0, 0)
        };
        Tick(area.round() as i64)
    }
    /// Inverse of [`Self::remapped_source_offset`]: timeline offset `rel` that consumes `source_offset` source ticks.
    pub fn timeline_offset_for_source(&self, source_offset: Tick) -> Tick {
        if source_offset == Tick::ZERO {
            return Tick::ZERO;
        }
        if !self.has_time_remap() {
            return Tick((source_offset.0 as f64 / self.speed.abs().max(1e-9)).round() as i64);
        }
        let target = source_offset.0;
        let bound = target.unsigned_abs().saturating_mul(100).saturating_add(1).min(i64::MAX as u64 / 2) as i64;
        let (mut lo, mut hi) = if target > 0 { (0i64, bound) } else { (-bound, 0i64) };
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.remapped_source_offset(Tick(mid)).0 < target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        Tick(lo)
    }
    /// Keep `"time_remap"` keyframes anchored to their original timeline positions after a trim or
    /// split that moved `self.source_in` from `old_source_in` and shifted the clip's In edge
    /// by `delta_timeline`.
    pub fn rebase_time_remap(&mut self, old_source_in: Tick, delta_timeline: Tick) {
        let shift = (self.source_in - old_source_in) - delta_timeline;
        if shift == Tick::ZERO {
            return;
        }
        if let Some(p) = self.effect_mut("time_remap").and_then(|e| e.params.get_mut("speed")) {
            for k in &mut p.keyframes {
                k.time += shift;
            }
        }
    }
    /// Media time displayed at timeline time `t` (honoring frame hold and time remapping).
    pub fn source_time_at(&self, t: Tick) -> Tick {
        if let Some(h) = self.frame_hold {
            return h;
        }
        self.moving_source_time_at(t)
    }
    /// Media time at which effects and intrinsic attributes are evaluated at timeline time `t`: a
    /// frame hold freezes them only with Hold Filters on; otherwise they animate through the hold.
    pub fn effect_time_at(&self, t: Tick) -> Tick {
        match self.frame_hold {
            Some(h) if self.hold_filters => h,
            Some(_) => self.moving_source_time_at(t),
            None => self.source_time_at(t),
        }
    }
    /// Media time at timeline time `t` ignoring any frame hold.
    pub fn moving_source_time_at(&self, t: Tick) -> Tick {
        let rel = t - self.start;
        if !self.has_time_remap() {
            let scaled = Tick((rel.0 as f64 * self.speed.abs()).round() as i64);
            return if self.reverse {
                self.source_in + Tick((self.duration.0 as f64 * self.speed.abs()).round() as i64) - scaled - Tick(1)
            } else {
                self.source_in + scaled
            };
        }
        let off = self.remapped_source_offset(rel);
        if self.reverse {
            self.source_in + self.remapped_source_offset(self.duration) - off - Tick(1)
        } else {
            self.source_in + off
        }
    }
    /// Media time consumed by the item (the source out point).
    pub fn source_out(&self) -> Tick {
        if !self.has_time_remap() {
            return self.source_in + Tick((self.duration.0 as f64 * self.speed.abs()).round() as i64);
        }
        self.source_in + self.remapped_source_offset(self.duration)
    }
    pub fn effect(&self, id: &str) -> Option<&EffectInstance> {
        self.effects.iter().find(|e| e.effect == id)
    }
    pub fn effect_mut(&mut self, id: &str) -> Option<&mut EffectInstance> {
        self.effects.iter_mut().find(|e| e.effect == id)
    }
    /// Standard (non-intrinsic) effects applied, for the fx badge.
    /// The Opacity effect has masks (the layer is cut out before Motion).
    pub fn has_opacity_masks(&self) -> bool {
        self.effect("opacity").is_some_and(|e| e.enabled && e.masks.iter().any(|m| m.mode != mask::MaskMode::None))
    }
    pub fn has_standard_effects(&self) -> bool {
        self.effects.iter().any(|e| e.def().is_some_and(|d| !d.intrinsic) && !graphic::is_layer(e))
    }
    /// The graphic layers (text / shape) of a graphic clip, in paint order (first = back).
    pub fn graphic_layers(&self) -> impl Iterator<Item = &EffectInstance> {
        self.effects.iter().filter(|e| graphic::is_layer(e))
    }
    pub fn has_modified_intrinsics(&self) -> bool {
        self.effects.iter().any(|e| {
            e.def().is_some_and(|d| d.intrinsic)
                && (e.is_animated()
                    || !e.masks.is_empty()
                    || e.def().is_some_and(|d| d.params.iter().any(|p| e.params.get(p.id).is_some_and(|v| !param_eq_default(&v.value, &p.default)))))
        })
    }
}

fn param_eq_default(v: &ParamValue, d: &ParamValue) -> bool {
    match (v, d) {
        (ParamValue::Vec2(_), ParamValue::Vec2(dd)) if dd.x.is_nan() => true,
        _ => v == d,
    }
}

/// Integrate clamped speed multiplier over timeline offsets `[a, b]` (`a < b`), splitting at
/// keyframe boundaries so `Hold` and `Linear` segments are exact and curved segments use Simpson's rule.
fn integrate_speed_range(param: &Param, origin: Tick, base_speed: f64, a: i64, b: i64) -> f64 {
    let eval = |u: i64| -> f64 { (base_speed * (param.scalar_at(Tick(origin.0.saturating_add(u))) / 100.0)).clamp(0.01, 100.0) };
    if param.keyframes.is_empty() {
        return eval(a) * (b - a) as f64;
    }
    let mut sum = 0.0;
    let mut cur = a;
    for (idx, kf) in param.keyframes.iter().enumerate() {
        let ku = kf.time.0.saturating_sub(origin.0);
        if ku <= cur {
            continue;
        }
        let last = ku.min(b);
        let previous = idx.checked_sub(1).map(|j| &param.keyframes[j]);
        let interp = previous.map(|key| {
            let (ease_out, ease_in) = temporal_eases(key, kf);
            match key.interp {
                Interpolation::Hold => Interpolation::Hold,
                _ if ease_out || ease_in => Interpolation::Bezier,
                _ => Interpolation::Linear,
            }
        });
        sum += integrate_segment(&eval, cur, last, interp);
        if last == b {
            return sum;
        }
        cur = last;
    }
    if cur < b {
        sum += eval(b) * (b - cur) as f64;
    }
    sum
}

fn integrate_segment(eval: &impl Fn(i64) -> f64, a: i64, b: i64, interp: Option<Interpolation>) -> f64 {
    let span = (b - a) as f64;
    if span <= 0.0 {
        return 0.0;
    }
    match interp {
        None | Some(Interpolation::Hold) => eval(a) * span,
        Some(Interpolation::Linear) => 0.5 * (eval(a) + eval(b)) * span,
        Some(_) => {
            // Composite Simpson's rule with 16 intervals (32 sub-steps).
            const PANELS: i64 = 16;
            let n = PANELS * 2;
            let mut acc = eval(a) + eval(b);
            for i in 1..n {
                let u = a + ((b - a) as f64 * (i as f64 / n as f64)).round() as i64;
                acc += if i % 2 == 0 { 2.0 } else { 4.0 } * eval(u);
            }
            acc * (span / (3.0 * n as f64))
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionAlign {
    #[default]
    CenterAtCut,
    StartAtCut,
    EndAtCut,
}

/// A transition on a track. `at` is the cut point (or clip edge for single-sided transitions).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub id: TransitionId,
    pub effect: EffectInstance,
    /// Timeline range covered by the transition.
    pub start: Tick,
    pub duration: Tick,
    /// Outgoing clip (left) and incoming clip (right); one may be None (fade from/to nothing).
    pub from: Option<ClipId>,
    pub to: Option<ClipId>,
    pub align: TransitionAlign,
    #[serde(default)]
    pub reverse: bool,
}

impl Transition {
    pub fn end(&self) -> Tick {
        self.start + self.duration
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::new(self.start, self.duration)
    }
    /// Progress 0..1 at timeline `t`.
    pub fn progress(&self, t: Tick) -> f64 {
        if self.duration.0 <= 0 {
            return 1.0;
        }
        (((t - self.start).0 as f64) / self.duration.0 as f64).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub kind: TrackKind,
    pub name: String,
    pub items: Vec<TrackItem>,
    pub transitions: Vec<Transition>,
    pub locked: bool,
    pub sync_lock: bool,
    /// Video: eye (output) toggle. Audio: not muted.
    pub enabled: bool,
    pub muted: bool,
    pub solo: bool,
    /// Audio track channel format.
    pub channels: AudioChannels,
    /// Audio track volume (dB) and pan (-100..100) for the Track Mixer.
    pub volume_db: f64,
    pub pan: f64,
    /// Track-level audio effects (mixer inserts, slots 1–5; `EffectInstance::post_fader` picks the side).
    #[serde(default)]
    pub effects: Vec<EffectInstance>,
    /// Audio Track Mixer state: automation mode and lanes, sends, output, record arm.
    #[serde(default)]
    pub mixer: MixerStrip,
    /// Colour label tinting the track's header and lane background (`None` = no colour).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<Label>,
}

impl Track {
    pub fn new(id: TrackId, kind: TrackKind, name: String) -> Self {
        Self {
            id,
            kind,
            name,
            items: Vec::new(),
            transitions: Vec::new(),
            locked: false,
            sync_lock: true,
            enabled: true,
            muted: false,
            solo: false,
            channels: AudioChannels::Stereo,
            volume_db: 0.0,
            pan: 0.0,
            effects: Vec::new(),
            mixer: MixerStrip::default(),
            label: None,
        }
    }
    pub fn end(&self) -> Tick {
        self.items.iter().map(|i| i.end()).max().unwrap_or(Tick::ZERO)
    }
    /// Item covering time `t`.
    pub fn item_at(&self, t: Tick) -> Option<&TrackItem> {
        // items are sorted by start
        let idx = self.items.partition_point(|i| i.start <= t);
        idx.checked_sub(1).map(|i| &self.items[i]).filter(|i| t < i.end())
    }
    pub fn item(&self, id: ClipId) -> Option<&TrackItem> {
        self.items.iter().find(|i| i.id == id)
    }
    pub fn item_mut(&mut self, id: ClipId) -> Option<&mut TrackItem> {
        self.items.iter_mut().find(|i| i.id == id)
    }
    pub fn sort(&mut self) {
        self.items.sort_by_key(|i| i.start);
        self.transitions.sort_by_key(|t| t.start);
    }
    /// Invariant check: items do not overlap.
    pub fn check(&self) -> Result<(), String> {
        // Validate before calling end(), including on a single-item track.
        self.check_bounds()?;
        for w in self.items.windows(2) {
            if w[0].end() > w[1].start {
                return Err(format!("{}: items {:?} and {:?} overlap", self.name, w[0].id, w[1].id));
            }
        }
        for i in &self.items {
            if i.duration.0 <= 0 {
                return Err(format!("{}: item {:?} has non-positive duration", self.name, i.id));
            }
        }
        Ok(())
    }
    /// Only the value bounds that keep timeline arithmetic from overflowing (no structural rules
    /// such as overlap or positive duration); what a loaded project must satisfy.
    pub fn check_bounds(&self) -> Result<(), String> {
        for item in &self.items {
            if !bounded_time_range(item.start, item.duration) {
                return Err(format!("{}: item {:?} is outside supported time bounds", self.name, item.id));
            }
        }
        for transition in &self.transitions {
            if !bounded_time_range(transition.start, transition.duration) {
                return Err(format!("{}: transition {:?} is outside supported time bounds", self.name, transition.id));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod time_remap_tests {
    use lantern_film_time::{TICKS_PER_SECOND, Tick};

    use super::{ClipId, Interpolation, ItemId, Label, ParamValue, TrackItem};
    use crate::{Keyframe, effect};

    fn sample_video_clip(duration_s: i64) -> TrackItem {
        TrackItem {
            id: ClipId(1),
            item: ItemId(1),
            name: "Clip".into(),
            label: Label::Iris,
            custom_label_color: None,
            start: Tick::ZERO,
            duration: Tick(duration_s * TICKS_PER_SECOND),
            source_in: Tick(TICKS_PER_SECOND),
            speed: 1.0,
            reverse: false,
            enabled: true,
            link: None,
            group: None,
            effects: effect::intrinsic_video(),
            markers: Vec::new(),
            gain_db: 0.0,
            frame_hold: None,
            scale_to_frame: false,
            essential: None,
            multicam: None,
            time_interpolation: Default::default(),
            maintain_pitch: false,
            hold_filters: false,
            field_options: None,
            source_channels: Vec::new(),
            audio_stream: 0,
            graphic: None,
        }
    }

    #[test]
    fn linear_speed_ramp_is_exact_and_strictly_monotonic() {
        let mut clip = sample_video_clip(4);
        assert!(!clip.has_time_remap());
        let source_in = clip.source_in;
        let p = clip.effect_mut("time_remap").unwrap().param_mut("speed").unwrap();
        // Ramp linearly from 400% at t=0s to 50% at t=4s -> average speed 225% -> 9.0s of source.
        p.keyframes = vec![
            Keyframe { time: source_in, value: ParamValue::Float(400.0), interp: Interpolation::Linear, out_influence: 1.0 / 3.0, in_influence: 1.0 / 3.0 },
            Keyframe {
                time: source_in + Tick(4 * TICKS_PER_SECOND),
                value: ParamValue::Float(50.0),
                interp: Interpolation::Linear,
                out_influence: 1.0 / 3.0,
                in_influence: 1.0 / 3.0,
            },
        ];
        assert!(clip.has_time_remap());
        let total = clip.source_out() - clip.source_in;
        assert!((total.0 - 9 * TICKS_PER_SECOND).abs() <= 2, "expected 9s source, got {}", total.0);

        let mut prev = clip.source_time_at(Tick::ZERO);
        for step in 1..=80 {
            let t = Tick(step * (TICKS_PER_SECOND / 20));
            let cur = clip.source_time_at(t);
            assert!(cur > prev, "expected strict monotonicity at step {step}: {cur:?} <= {prev:?}");
            prev = cur;
        }
        // Inverse lookup round-trips within 1 tick.
        for s in [1, 3, 6, 9] {
            let src_off = Tick(s * TICKS_PER_SECOND);
            let tl_off = clip.timeline_offset_for_source(src_off);
            let back = clip.remapped_source_offset(tl_off);
            assert!((back.0 - src_off.0).abs() <= 100, "inverse drift too large: {back:?} vs {src_off:?}");
        }
    }

    #[test]
    fn bezier_speed_ramp_preserves_content_across_in_trim() {
        let mut clip = sample_video_clip(4);
        let source_in = clip.source_in;
        let p = clip.effect_mut("time_remap").unwrap().param_mut("speed").unwrap();
        p.keyframes = vec![
            Keyframe { time: source_in, value: ParamValue::Float(200.0), interp: Interpolation::Bezier, out_influence: 0.4, in_influence: 0.4 },
            Keyframe {
                time: source_in + Tick(2 * TICKS_PER_SECOND),
                value: ParamValue::Float(50.0),
                interp: Interpolation::Bezier,
                out_influence: 0.4,
                in_influence: 0.4,
            },
        ];
        let probe_t = Tick(3 * TICKS_PER_SECOND);
        let before = clip.source_time_at(probe_t);

        // Trim In edge right by 1s.
        let delta = Tick(TICKS_PER_SECOND);
        clip.source_in += clip.remapped_source_offset(delta);
        clip.start += delta;
        clip.duration -= delta;
        clip.rebase_time_remap(source_in, delta);

        let after = clip.source_time_at(probe_t);
        assert!((after.0 - before.0).abs() <= 10, "content shifted under In trim: {before:?} -> {after:?}");
    }

    #[test]
    fn linear_key_followed_by_ease_in_integrates_the_incoming_handle() {
        let mut clip = sample_video_clip(1);
        let source_in = clip.source_in;
        let duration = clip.duration;
        let p = clip.effect_mut("time_remap").unwrap().param_mut("speed").unwrap();
        p.put_keyframe(source_in, ParamValue::Float(400.0));
        p.put_keyframe(source_in + duration, ParamValue::Float(100.0));
        p.keyframes[1].interp = Interpolation::EaseIn;
        let expected = Tick(TICKS_PER_SECOND * 9 / 4);
        assert!((clip.remapped_source_offset(duration) - expected).0.abs() <= 100);
    }
}
