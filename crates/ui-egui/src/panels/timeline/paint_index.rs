// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};

use lantern_film_edit::through::{ThroughEdit, is_through_edit};
use lantern_film_project::{ClipId, Sequence, Track, TrackId};
use lantern_film_time::Tick;

#[derive(Default)]
pub(super) struct PaintIndex(Option<(Weak<Sequence>, Arc<SequencePaintIndex>)>);

impl PaintIndex {
    pub(super) fn get(&mut self, sequence: &Arc<Sequence>) -> Arc<SequencePaintIndex> {
        if let Some((cached, index)) = &self.0
            && cached.as_ptr() == Arc::as_ptr(sequence)
        {
            return index.clone();
        }
        // Keep the first track for a duplicate id, as Sequence::track does.
        let mut tracks = HashMap::new();
        for track in sequence.all_tracks() {
            tracks.entry(track.id).or_insert_with(|| TrackPaintIndex::new(track));
        }
        let index = Arc::new(SequencePaintIndex { tracks, duration: sequence.duration() });
        self.0 = Some((Arc::downgrade(sequence), index.clone()));
        index
    }
}

pub(super) struct SequencePaintIndex {
    pub(super) tracks: HashMap<TrackId, TrackPaintIndex>,
    pub(super) duration: Tick,
}

struct Span {
    position: usize,
    start: Tick,
    end: Tick,
    max_end: Tick,
    through: OnceLock<bool>,
}

pub(super) struct TrackPaintIndex {
    spans: Vec<Span>,
    positions: HashMap<ClipId, usize>,
    track_order_is_time_order: bool,
}

impl TrackPaintIndex {
    fn new(track: &Track) -> Self {
        let mut spans = Vec::with_capacity(track.items.len());
        let mut positions = HashMap::with_capacity(track.items.len());
        for (position, clip) in track.items.iter().enumerate() {
            let end = clip.end();
            spans.push(Span { position, start: clip.start, end, max_end: end, through: OnceLock::new() });
            positions.entry(clip.id).or_insert(position);
        }
        let track_order_is_time_order = spans.is_sorted_by_key(|span| span.start);
        if !track_order_is_time_order {
            spans.sort_by_key(|span| span.start);
        }
        let mut max_end = Tick(i64::MIN);
        for span in &mut spans {
            max_end = max_end.max(span.end);
            span.max_end = max_end;
        }
        Self { spans, positions, track_order_is_time_order }
    }

    pub(super) fn visible(&self, visible: (Tick, Tick), previews: impl Iterator<Item = ClipId>) -> Vec<usize> {
        let last = self.spans.partition_point(|span| span.start <= visible.1);
        let first = self.spans[..last].partition_point(|span| span.max_end < visible.0);
        let mut positions: Vec<_> = self.spans[first..last]
            .iter()
            .filter(|span| span.end >= visible.0)
            .map(|span| span.position)
            .collect();
        let visible_count = positions.len();
        positions.extend(previews.filter_map(|id| self.position(id)));
        if !self.track_order_is_time_order || positions.len() != visible_count {
            positions.sort_unstable();
            positions.dedup();
        }
        positions
    }

    pub(super) fn position(&self, id: ClipId) -> Option<usize> {
        self.positions.get(&id).copied()
    }

    pub(super) fn through(&self, track: &Track, x: impl Fn(Tick) -> f32, left: f32, right: f32) -> Vec<ThroughEdit> {
        let first = self.spans.partition_point(|span| x(span.start) < left);
        let last = self.spans.partition_point(|span| x(span.start) <= right);
        let mut cuts = Vec::new();
        for span in &self.spans[first.min(last)..last] {
            let right = span.position;
            let Some(left) = right.checked_sub(1) else { continue };
            let (a, b) = (&track.items[left], &track.items[right]);
            // Only compare the attributes of cuts that become visible, once per index.
            if *span.through.get_or_init(|| is_through_edit(a, b)) {
                cuts.push((right, ThroughEdit { track: track.id, left: a.id, right: b.id, time: b.start }));
            }
        }
        if !self.track_order_is_time_order {
            cuts.sort_unstable_by_key(|(position, _)| *position);
        }
        cuts.into_iter().map(|(_, cut)| cut).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, PaintIndex, TrackPaintIndex};
    use lantern_film_project::{Project, SequenceSettings, Track, TrackKind};
    use lantern_film_time::{Tick, TimeRange};

    #[test]
    fn viewport_keeps_overlap_paint_order_and_includes_offscreen_drag_previews() {
        let mut project = Project::new("Test");
        let sequence = project.new_sequence("Sequence", SequenceSettings::default(), 1, 0, None);
        let track_id = project.sequence(sequence).unwrap().video_tracks[0].id;
        let rate = project.sequence(sequence).unwrap().settings.frame_rate;
        let mut track = Track::new(track_id, TrackKind::Video, "V1".into());
        for (start, duration) in [(80, 10), (0, 50), (15, 10), (12, 2)] {
            let mut clip = project.make_track_item(sequence, TrackKind::Video, Tick(start), TimeRange::new(Tick::ZERO, Tick(duration)), rate).unwrap();
            clip.duration = Tick(duration);
            track.items.push(clip);
        }
        let index = TrackPaintIndex::new(&track);
        let viewport = (Tick(15), Tick(20));
        assert_eq!(index.visible(viewport, std::iter::empty()), [1, 2]);
        assert_eq!(index.visible(viewport, [track.items[0].id, track.items[2].id].into_iter()), [0, 1, 2]);
    }

    #[test]
    fn editing_the_sequence_invalidates_the_clip_and_through_edit_indices() {
        let mut project = Project::new("Test");
        let sequence = project.new_sequence("Sequence", SequenceSettings::default(), 1, 0, None);
        let rate = project.sequence(sequence).unwrap().settings.frame_rate;
        let mut left = project.make_track_item(sequence, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, Tick(10)), rate).unwrap();
        left.duration = Tick(10);
        // Intrinsic video Motion defaults use NaN for unresolved "auto" points, which compare unequal.
        left.effects.clear();
        let mut right = left.clone();
        right.id.0 += 1;
        right.start = Tick(10);
        right.source_in = Tick(10);
        let mut seq = Arc::new(project.sequence(sequence).unwrap().clone());
        let id = seq.video_tracks[0].id;
        Arc::make_mut(&mut seq).video_tracks[0].items = vec![left, right];
        let x = |t: Tick| t.0 as f32;
        let mut cache = PaintIndex::default();
        let first = cache.get(&seq);
        assert!(Arc::ptr_eq(&first, &cache.get(&seq)));
        assert_eq!(first.duration, Tick(20));
        let track = &seq.video_tracks[0];
        assert!(first.tracks[&id].through(track, x, 0.0, 9.0).is_empty());
        assert_eq!(first.tracks[&id].through(track, x, 10.0, 10.0).len(), 1);
        Arc::make_mut(&mut seq).video_tracks[0].items[1].start = Tick(20);
        let second = cache.get(&seq);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(second.duration, Tick(30));
        assert!(second.tracks[&id].through(&seq.video_tracks[0], x, 0.0, 25.0).is_empty());
        assert!(second.tracks[&id].visible((Tick(11), Tick(19)), std::iter::empty()).is_empty());
    }
}
