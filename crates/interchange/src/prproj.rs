//! Clean-room importer for gzipped or uncompressed XML `.prproj` project files.
//!
//! Maps project bins, media references, sequences, video/audio tracks, clips, transitions,
//! markers, and intrinsic effects (`Motion`, `Opacity`, `Volume`). Unrecognized effects and
//! unsupported constructs are recorded in the [`Report`] rather than failing the import.

use std::collections::{HashMap, HashSet};
use std::io::Read;

use flate2::read::GzDecoder;
use lantern_film_geom::Vec2;
use lantern_film_project::{
    BinId, ItemId, Label, Marker, MarkerId, MarkerKind, Param, ParamValue, Sequence, TrackItem, TrackKind, Transition, TransitionAlign, TransitionId,
    effect::find_effect_by_name,
};
use lantern_film_time::{FrameRate, TICKS_PER_SECOND, Tick};
use roxmltree::{Document, Node};

use crate::common::{Builder, MAX_IMPORTED_TRACKS, MediaSpec, empty_sequence, file_stem, gain_to_db, resolve_path, set_param, settings_for, transition_effect};
use crate::{Error, Format, ImportOptions, Imported, Report, Result};

/// Maximum decompressed XML size accepted for a `.prproj` document (128 MiB).
const MAX_DECOMPRESSED_BYTES: usize = 128 * 1024 * 1024;
/// Maximum bin traversal depth to guard against cyclic `ObjectURef` graphs.
const MAX_BIN_DEPTH: usize = 64;
/// Most XML nodes a `.prproj` may hold; real projects are far smaller.
const MAX_XML_NODES: u32 = 1_000_000;
/// Maximum total number of bins created from one `.prproj` document.
const MAX_IMPORTED_BINS: usize = 10_000;

/// Return true if `bytes` look like a `.prproj` document (uncompressed XML or gzipped XML
/// containing `<PremiereData`).
pub(crate) fn sniff(bytes: &[u8]) -> bool {
    if is_gzip(bytes) {
        let mut decoder = GzDecoder::new(bytes);
        let mut buf = [0u8; 4096];
        let mut filled = 0;
        while filled < buf.len() {
            match decoder.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(_) => return false,
            }
        }
        return contains_root_marker(&buf[..filled]);
    }
    let head = &bytes[..bytes.len().min(4096)];
    contains_root_marker(head)
}

fn is_gzip(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b
}

fn contains_root_marker(head: &[u8]) -> bool {
    let text = String::from_utf8_lossy(head);
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    trimmed.starts_with('<') && trimmed.contains("<PremiereData")
}

/// Decompress gzipped bytes (if gzipped) with a strict upper bound, or decode UTF-8 XML directly.
fn decode_xml_bytes(bytes: &[u8]) -> Result<String> {
    let raw = if is_gzip(bytes) {
        let mut decoder = GzDecoder::new(bytes).take((MAX_DECOMPRESSED_BYTES + 1) as u64);
        let mut out = Vec::new();
        decoder.read_to_end(&mut out).map_err(|e| Error::parse(Format::Prproj, format!("invalid gzip stream: {e}")))?;
        if out.len() > MAX_DECOMPRESSED_BYTES {
            return Err(Error::parse(Format::Prproj, "decompressed document exceeds size limit"));
        }
        out
    } else {
        if bytes.len() > MAX_DECOMPRESSED_BYTES {
            return Err(Error::parse(Format::Prproj, "document exceeds size limit"));
        }
        bytes.to_vec()
    };
    let slice = raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&raw);
    match std::str::from_utf8(slice) {
        Ok(s) => Ok(s.to_string()),
        Err(_) => Ok(slice.iter().map(|&b| b as char).collect()),
    }
}

/// Import a `.prproj` document (gzipped or plain XML) into a standalone project fragment.
pub fn import(bytes: &[u8], opts: &ImportOptions, report: &mut Report) -> Result<Imported> {
    let xml = decode_xml_bytes(bytes)?;
    // Node ceiling (the parser also refuses documents nested past its own depth limit): a crafted
    // project cannot make the importer walk millions of nodes.
    let options = roxmltree::ParsingOptions { nodes_limit: MAX_XML_NODES, ..Default::default() };
    let doc = Document::parse_with_options(&xml, options).map_err(|e| Error::parse(Format::Prproj, e.to_string()))?;
    let root = doc.root_element();
    if root.tag_name().name() != "PremiereData" {
        return Err(Error::parse(Format::Prproj, format!("expected <PremiereData>, found <{}>", root.tag_name().name())));
    }

    let index = ObjectIndex::build(root);
    let project_name = opts.name.as_deref().unwrap_or("Imported Project");
    let mut ctx = ImportCtx {
        index: &index,
        builder: Builder::new(project_name),
        opts,
        report,
        media_by_uid: HashMap::new(),
        media_by_master: HashMap::new(),
        sequence_bins: HashMap::new(),
    };

    ctx.import_root_bins();
    ctx.import_sequences();

    let imported = ctx.builder.finish();
    if imported.sequences.is_empty() && imported.project.items.is_empty() {
        return Err(Error::Empty);
    }
    Ok(imported)
}

struct ObjectIndex<'a, 'input> {
    by_id: HashMap<&'a str, Node<'a, 'input>>,
    by_uid: HashMap<&'a str, Node<'a, 'input>>,
    sequences: Vec<Node<'a, 'input>>,
    projects: Vec<Node<'a, 'input>>,
}

impl<'a, 'input> ObjectIndex<'a, 'input> {
    fn build(root: Node<'a, 'input>) -> Self {
        let mut idx = Self {
            by_id: HashMap::new(),
            by_uid: HashMap::new(),
            sequences: Vec::new(),
            projects: Vec::new(),
        };
        for child in root.children().filter(|n| n.is_element()) {
            if let Some(id) = child.attribute("ObjectID") {
                idx.by_id.insert(id, child);
            }
            if let Some(uid) = child.attribute("ObjectUID") {
                idx.by_uid.insert(uid, child);
            }
            match child.tag_name().name() {
                "Sequence" => idx.sequences.push(child),
                "Project" => idx.projects.push(child),
                _ => {}
            }
        }
        idx
    }

    fn resolve<'b>(&'b self, node: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
        if let Some(r) = node.attribute("ObjectRef") {
            return self.by_id.get(r).copied();
        }
        if let Some(u) = node.attribute("ObjectURef") {
            return self.by_uid.get(u).copied();
        }
        None
    }

    fn resolve_child<'b>(&'b self, parent: Node<'a, 'input>, tag: &str) -> Option<Node<'a, 'input>> {
        let child = child_elem(parent, tag)?;
        self.resolve(child)
    }
}

struct ImportCtx<'a, 'input, 'r> {
    index: &'a ObjectIndex<'a, 'input>,
    builder: Builder,
    opts: &'a ImportOptions,
    report: &'r mut Report,
    media_by_uid: HashMap<String, ItemId>,
    media_by_master: HashMap<String, ItemId>,
    sequence_bins: HashMap<String, Option<BinId>>,
}

impl<'a, 'input, 'r> ImportCtx<'a, 'input, 'r> {
    fn import_root_bins(&mut self) {
        let mut visited = HashSet::new();
        let mut seen_nodes = HashSet::new();
        let mut bin_count = 0usize;
        for &proj in &self.index.projects {
            if let Some(root_item) = self.index.resolve_child(proj, "RootProjectItem") {
                self.walk_bin_children(root_item, None, 0, &mut visited, &mut seen_nodes, &mut bin_count);
            }
        }
    }

    fn walk_bin_children(
        &mut self,
        container: Node<'a, 'input>,
        parent_bin: Option<BinId>,
        depth: usize,
        visited: &mut HashSet<&'a str>,
        seen_nodes: &mut HashSet<roxmltree::NodeId>,
        bin_count: &mut usize,
    ) {
        if depth >= MAX_BIN_DEPTH {
            return;
        }
        let Some(items_node) = child_elem(container, "Items") else { return };
        for item_ref in items_node.children().filter(|n| n.is_element() && n.tag_name().name() == "Item") {
            let Some(target) = self.index.resolve(item_ref) else { continue };
            if let Some(uid) = target.attribute("ObjectUID")
                && !visited.insert(uid)
            {
                continue;
            }
            // Dedupe by node identity so items without an `ObjectUID` cannot be revisited
            // (self-referencing `ObjectRef` items would otherwise recurse exponentially).
            if !seen_nodes.insert(target.id()) {
                if target.tag_name().name() == "BinProjectItem" {
                    self.report.warn("project bin is referenced more than once or forms a cycle; repeated references were skipped");
                }
                continue;
            }
            match target.tag_name().name() {
                "BinProjectItem" => {
                    if *bin_count >= MAX_IMPORTED_BINS {
                        if *bin_count == MAX_IMPORTED_BINS {
                            *bin_count += 1;
                            self.report.warn(format!("project has more than {MAX_IMPORTED_BINS} bins; the remaining bins were skipped"));
                        }
                        continue;
                    }
                    *bin_count += 1;
                    let name = project_item_name(target).unwrap_or("Bin");
                    let bin_id = self.builder.bin(name, parent_bin);
                    self.walk_bin_children(target, Some(bin_id), depth + 1, visited, seen_nodes, bin_count);
                }
                "ClipProjectItem" => {
                    self.register_clip_project_item(target, parent_bin);
                }
                _ => {}
            }
        }
    }

    fn register_clip_project_item(&mut self, item: Node<'a, 'input>, bin: Option<BinId>) {
        let Some(master) = self.index.resolve_child(item, "MasterClip") else { return };
        let Some(master_uid) = master.attribute("ObjectUID") else { return };
        // If this MasterClip references a Sequence, record its target bin for sequence import.
        if let Some(seq_uid) = self.find_sequence_uid_for_master(master) {
            self.sequence_bins.insert(seq_uid.to_string(), bin);
            return;
        }
        if let Some(media_node) = self.find_media_for_master(master) {
            let fallback_name = project_item_name(item).or_else(|| child_text(master, "Name"));
            let id = self.ensure_media(media_node, fallback_name, bin);
            self.media_by_master.insert(master_uid.to_string(), id);
        }
    }

    fn find_sequence_uid_for_master(&self, master: Node<'a, 'input>) -> Option<&'a str> {
        let clips = child_elem(master, "Clips")?;
        for cref in clips.children().filter(|n| n.is_element()) {
            let clip_wrap = self.index.resolve(cref)?;
            let source = self.clip_source_node(clip_wrap)?;
            if source.tag_name().name() == "SequenceSource"
                && let Some(seq) = self.index.resolve_child(source, "Sequence")
            {
                return seq.attribute("ObjectUID");
            }
        }
        None
    }

    fn find_media_for_master(&self, master: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
        let clips = child_elem(master, "Clips")?;
        for cref in clips.children().filter(|n| n.is_element()) {
            let Some(clip_wrap) = self.index.resolve(cref) else { continue };
            if let Some(media) = self.media_from_clip_node(clip_wrap) {
                return Some(media);
            }
        }
        None
    }

    fn clip_source_node(&self, clip_node: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
        let inner = child_elem(clip_node, "Clip").unwrap_or(clip_node);
        self.index.resolve_child(inner, "Source")
    }

    fn media_from_clip_node(&self, clip_node: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
        let source = self.clip_source_node(clip_node)?;
        if let Some(media) = self.index.resolve_child(source, "Media") {
            return Some(media);
        }
        if let Some(ms) = child_elem(source, "MediaSource")
            && let Some(media) = self.index.resolve_child(ms, "Media")
        {
            return Some(media);
        }
        None
    }

    fn ensure_media(&mut self, media: Node<'a, 'input>, fallback_name: Option<&str>, bin: Option<BinId>) -> ItemId {
        let key = media.attribute("ObjectUID").or_else(|| media.attribute("ObjectID")).unwrap_or("");
        if !key.is_empty()
            && let Some(&existing) = self.media_by_uid.get(key)
        {
            return existing;
        }
        let raw_path = child_text(media, "ActualMediaFilePath").or_else(|| child_text(media, "FilePath")).unwrap_or("");
        let resolved = if raw_path.is_empty() {
            String::new()
        } else {
            resolve_path(raw_path, self.opts.base_dir.as_deref())
        };
        let name = fallback_name
            .filter(|s| !s.is_empty())
            .or_else(|| child_text(media, "Title").filter(|s| !s.is_empty()))
            .unwrap_or_else(|| if resolved.is_empty() { "Media" } else { file_stem(&resolved) });

        let spec = self.parse_media_spec(media);
        let dedup_key = if !resolved.is_empty() { resolved.clone() } else { format!("uid:{key}:{name}") };
        let id = self.builder.file_media(&dedup_key, name, &resolved, &spec, bin);
        if !key.is_empty() {
            self.media_by_uid.insert(key.to_string(), id);
        }
        id
    }

    fn parse_media_spec(&self, media: Node<'a, 'input>) -> MediaSpec {
        let mut spec = MediaSpec {
            duration: parse_ticks(child_text(media, "Duration")),
            ..Default::default()
        };
        if let Some(vs) = self.index.resolve_child(media, "VideoStream") {
            let (w, h) = child_text(vs, "FrameRect").and_then(parse_frame_rect).unwrap_or((1920, 1080));
            let rate = child_text(vs, "FrameRate").and_then(parse_tick_rate).unwrap_or(FrameRate::FPS_24);
            spec.video = Some((w, h, rate));
        }
        if let Some(as_node) = self.index.resolve_child(media, "AudioStream") {
            let sr = child_text(as_node, "FrameRate")
                .or_else(|| child_text(as_node, "SampleRate"))
                .and_then(parse_audio_rate)
                .unwrap_or(48_000);
            let ch = child_text(as_node, "Channels").and_then(|s| s.trim().parse::<u32>().ok()).filter(|&c| c > 0).unwrap_or(2);
            spec.audio = Some((sr, ch));
        }
        spec
    }

    fn import_sequences(&mut self) {
        let sequences = self.index.sequences.clone();
        for seq_node in sequences {
            self.import_one_sequence(seq_node);
        }
    }

    fn import_one_sequence(&mut self, seq_node: Node<'a, 'input>) {
        let name = child_text(seq_node, "Name").filter(|s| !s.is_empty()).unwrap_or("Sequence");
        let bin = seq_node.attribute("ObjectUID").and_then(|u| self.sequence_bins.get(u).copied()).flatten();

        let (video_groups, audio_groups) = self.collect_track_groups(seq_node);
        let (width, height, rate) = video_groups.first().map(|&g| self.video_group_settings(g)).unwrap_or((1920, 1080, FrameRate::FPS_24));
        let settings = settings_for(rate, width, height, false);
        let seq_id = self.builder.reserve_sequence(name, settings, bin);
        let mut seq = empty_sequence(settings_for(rate, width, height, false));

        if let Some(markers_node) = self.index.resolve_child(seq_node, "Markers") {
            seq.markers = self.parse_markers(markers_node);
        }

        for group in video_groups {
            self.import_track_group(group, TrackKind::Video, &mut seq, (width, height));
        }
        for group in audio_groups {
            self.import_track_group(group, TrackKind::Audio, &mut seq, (width, height));
        }

        self.builder.put_sequence(seq_id, seq);
        self.builder.top.push(seq_id);
    }

    fn collect_track_groups(&self, seq_node: Node<'a, 'input>) -> (Vec<Node<'a, 'input>>, Vec<Node<'a, 'input>>) {
        let mut video = Vec::new();
        let mut audio = Vec::new();
        let Some(tgs) = child_elem(seq_node, "TrackGroups") else { return (video, audio) };
        for tg in tgs.children().filter(|n| n.is_element() && n.tag_name().name() == "TrackGroup") {
            let Some(group_node) = self.index.resolve_child(tg, "Second") else { continue };
            match group_node.tag_name().name() {
                "VideoTrackGroup" => video.push(group_node),
                "AudioTrackGroup" => audio.push(group_node),
                _ => {}
            }
        }
        (video, audio)
    }

    fn video_group_settings(&self, group: Node<'a, 'input>) -> (u32, u32, FrameRate) {
        let (w, h) = child_text(group, "FrameRect").and_then(parse_frame_rect).unwrap_or((1920, 1080));
        let rate = child_text(group, "FrameRate").and_then(parse_tick_rate).unwrap_or(FrameRate::FPS_24);
        (w, h, rate)
    }

    fn import_track_group(&mut self, group: Node<'a, 'input>, kind: TrackKind, seq: &mut Sequence, frame_size: (u32, u32)) {
        let Some(tracks_node) = child_elem(group, "Tracks") else { return };
        for (idx, tref) in tracks_node.children().filter(|n| n.is_element() && n.tag_name().name() == "Track").enumerate() {
            if idx >= MAX_IMPORTED_TRACKS {
                self.report.warn(format!("track index {} exceeds maximum supported tracks ({MAX_IMPORTED_TRACKS}); skipped", idx + 1));
                break;
            }
            let Some(track_node) = self.index.resolve(tref) else { continue };
            if !self.builder.ensure_tracks(seq, kind, idx + 1) {
                continue;
            }
            self.import_track_flags(track_node, seq, kind, idx);
            self.import_track_clips(track_node, seq, kind, idx, frame_size);
            self.import_track_transitions(track_node, seq, kind, idx);
        }
    }

    fn import_track_flags(&mut self, track_node: Node<'a, 'input>, seq: &mut Sequence, kind: TrackKind, idx: usize) {
        let inner = child_elem(track_node, "ClipTrack").and_then(|c| child_elem(c, "Track")).unwrap_or(track_node);
        let track = &mut seq.tracks_mut(kind)[idx];
        if let Some(name) = child_text(inner, "Name").filter(|s| !s.is_empty()) {
            track.name = name.to_string();
        }
        if parse_bool(child_text(inner, "IsLocked")) {
            track.locked = true;
        }
        if parse_bool(child_text(inner, "IsMuted")) || parse_bool(child_text(inner, "IsDisabled")) {
            track.muted = true;
        }
    }

    fn import_track_clips(&mut self, track_node: Node<'a, 'input>, seq: &mut Sequence, kind: TrackKind, idx: usize, frame_size: (u32, u32)) {
        let Some(clip_items) = child_elem(track_node, "ClipItems") else { return };
        let Some(track_items) = child_elem(clip_items, "TrackItems") else { return };
        for item_ref in track_items.children().filter(|n| n.is_element() && n.tag_name().name() == "TrackItem") {
            let Some(item_node) = self.index.resolve(item_ref) else { continue };
            if let Some(clip) = self.parse_clip_track_item(item_node, kind, frame_size) {
                seq.tracks_mut(kind)[idx].items.push(clip);
            }
        }
        seq.tracks_mut(kind)[idx].sort();
    }

    fn parse_clip_track_item(&mut self, item_node: Node<'a, 'input>, kind: TrackKind, frame_size: (u32, u32)) -> Option<TrackItem> {
        let cti = child_elem(item_node, "ClipTrackItem").unwrap_or(item_node);
        let ti = child_elem(cti, "TrackItem").unwrap_or(cti);
        let start = parse_ticks(child_text(ti, "Start"))?;
        let end = parse_ticks(child_text(ti, "End"))?;
        if end <= start {
            return None;
        }
        let duration = end - start;

        let subclip = self.index.resolve_child(cti, "SubClip");
        let clip_node = subclip.and_then(|sc| self.index.resolve_child(sc, "Clip"));
        let clip_inner = clip_node.and_then(|c| child_elem(c, "Clip")).or(clip_node);

        let source_in = clip_inner.and_then(|c| parse_ticks(child_text(c, "InPoint"))).unwrap_or(Tick::ZERO).max(Tick::ZERO);
        let clip_name = subclip
            .and_then(|sc| child_text(sc, "Name"))
            .or_else(|| child_text(ti, "Name"))
            .filter(|s| !s.is_empty())
            .unwrap_or("Clip");

        let media_id = self.resolve_clip_media(cti, subclip, clip_node, clip_name);
        let mut clip = self.builder.clip(media_id, kind, clip_name, start, duration, source_in);

        if let Some(c) = clip_inner {
            if let Some(speed) = child_text(c, "Speed").and_then(|s| s.trim().parse::<f64>().ok())
                && speed.is_finite()
                && speed.abs() > 1e-6
            {
                clip.speed = speed.abs();
                if speed < 0.0 {
                    clip.reverse = true;
                }
            }
            if parse_bool(child_text(c, "Reversed")) {
                clip.reverse = true;
            }
            if let Some(markers_node) = self.index.resolve_child(c, "Markers") {
                clip.markers = self.parse_markers(markers_node);
            }
        }
        if parse_bool(child_text(ti, "IsDisabled")) {
            clip.enabled = false;
        }

        if let Some(chain) = self.component_chain(cti) {
            self.apply_components(&mut clip, chain, kind, frame_size);
        }
        Some(clip)
    }

    fn resolve_clip_media(&mut self, cti: Node<'a, 'input>, subclip: Option<Node<'a, 'input>>, clip_node: Option<Node<'a, 'input>>, name: &str) -> ItemId {
        if let Some(master) = subclip.and_then(|sc| self.index.resolve_child(sc, "MasterClip"))
            && let Some(uid) = master.attribute("ObjectUID")
            && let Some(&id) = self.media_by_master.get(uid)
        {
            return id;
        }
        if let Some(media) = clip_node.and_then(|c| self.media_from_clip_node(c)) {
            return self.ensure_media(media, Some(name), None);
        }
        if let Some(media) = self.index.resolve_child(cti, "Media") {
            return self.ensure_media(media, Some(name), None);
        }
        let spec = MediaSpec::default();
        self.builder.file_media(&format!("offline:{name}"), name, "", &spec, None)
    }

    fn component_chain(&self, cti: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
        let owner = child_elem(cti, "ComponentOwner").unwrap_or(cti);
        self.index.resolve_child(owner, "Components")
    }

    fn apply_components(&mut self, clip: &mut TrackItem, chain: Node<'a, 'input>, kind: TrackKind, frame_size: (u32, u32)) {
        let Some(comps) = child_elem(chain, "Components") else { return };
        for cref in comps.children().filter(|n| n.is_element() && n.tag_name().name() == "Component") {
            let Some(comp) = self.index.resolve(cref) else { continue };
            self.apply_single_component(clip, comp, kind, frame_size);
        }
    }

    fn apply_single_component(&mut self, clip: &mut TrackItem, comp: Node<'a, 'input>, kind: TrackKind, frame_size: (u32, u32)) {
        let inner = child_elem(comp, "Component").unwrap_or(comp);
        let display = child_text(inner, "DisplayName").unwrap_or("").trim();
        let match_name = child_text(inner, "MatchName").unwrap_or("").trim();
        let key = if !match_name.is_empty() { match_name } else { display };
        if key.is_empty() {
            return;
        }
        let params = self.collect_component_params(inner);
        match (kind, key.to_ascii_lowercase().as_str()) {
            (TrackKind::Video, "ae.adbe motion" | "motion") => apply_motion_params(clip, &params, frame_size),
            (TrackKind::Video, "ae.adbe opacity" | "opacity") => apply_opacity_params(clip, &params),
            (TrackKind::Audio, "ae.adbe volume" | "volume" | "ae.adbe audio levels") => apply_volume_params(clip, &params),
            _ => {
                let label = if !display.is_empty() { display } else { match_name };
                if let Some(def) = find_effect_by_name(label) {
                    if clip.effect(def.id).is_none() {
                        clip.effects.push(def.instance());
                    }
                } else {
                    self.report.warn(format!("effect \"{label}\" is not supported and was skipped"));
                }
            }
        }
    }

    fn collect_component_params(&self, comp_inner: Node<'a, 'input>) -> HashMap<String, String> {
        let mut out = HashMap::new();
        let Some(params_node) = child_elem(comp_inner, "Params") else { return out };
        for pref in params_node.children().filter(|n| n.is_element() && n.tag_name().name() == "Param") {
            let Some(param_node) = self.index.resolve(pref) else { continue };
            let p_inner = child_elem(param_node, "ComponentParam").unwrap_or(param_node);
            let Some(name) = child_text(p_inner, "Name").filter(|s| !s.is_empty()) else { continue };
            if let Some(val) = child_text(p_inner, "StartKeyframe").or_else(|| child_text(p_inner, "CurrentValue")) {
                out.insert(name.trim().to_ascii_lowercase(), val.trim().to_string());
            }
        }
        out
    }

    fn import_track_transitions(&mut self, track_node: Node<'a, 'input>, seq: &mut Sequence, kind: TrackKind, idx: usize) {
        let Some(clip_items) = child_elem(track_node, "ClipItems") else { return };
        let Some(trans_items) = child_elem(clip_items, "TransitionItems") else { return };
        let audio = kind == TrackKind::Audio;
        for tref in trans_items.children().filter(|n| n.is_element() && n.tag_name().name() == "TransitionItem") {
            let Some(tnode) = self.index.resolve(tref) else { continue };
            let tti = child_elem(tnode, "TransitionTrackItem").unwrap_or(tnode);
            let ti = child_elem(tti, "TrackItem").unwrap_or(tti);
            let (Some(start), Some(end)) = (parse_ticks(child_text(ti, "Start")), parse_ticks(child_text(ti, "End"))) else {
                continue;
            };
            if end <= start {
                continue;
            }
            let name = child_text(tti, "TransitionName")
                .or_else(|| self.index.resolve_child(tti, "Effect").and_then(|e| child_text(e, "DisplayName")))
                .filter(|s| !s.is_empty())
                .unwrap_or(if audio { "Constant Power" } else { "Cross Dissolve" });
            let effect = transition_effect(name, audio, self.report);
            let duration = end - start;
            let track = &seq.tracks(kind)[idx];
            let from = track.items.iter().find(|c| c.end() >= start && c.end() <= end).map(|c| c.id);
            let to = track.items.iter().find(|c| c.start >= start && c.start <= end).map(|c| c.id);
            let align = match (from, to) {
                (Some(_), Some(_)) => TransitionAlign::CenterAtCut,
                (Some(_), None) => TransitionAlign::EndAtCut,
                (None, Some(_)) => TransitionAlign::StartAtCut,
                (None, None) => TransitionAlign::CenterAtCut,
            };
            let id = TransitionId(self.builder.alloc());
            seq.tracks_mut(kind)[idx].transitions.push(Transition {
                id,
                effect,
                start,
                duration,
                from,
                to,
                align,
                reverse: false,
            });
        }
    }

    fn parse_markers(&mut self, markers_node: Node<'a, 'input>) -> Vec<Marker> {
        let mut out = Vec::new();
        let list = child_elem(markers_node, "Markers").unwrap_or(markers_node);
        for child in list.children().filter(|n| n.is_element()) {
            let mnode = self.index.resolve(child).unwrap_or(child);
            let Some(start) = parse_ticks(child_text(mnode, "StartTime")) else { continue };
            let duration = parse_ticks(child_text(mnode, "Duration")).unwrap_or(Tick::ZERO).max(Tick::ZERO);
            let name = child_text(mnode, "Name").unwrap_or("").trim().to_string();
            let comment = child_text(mnode, "Comment").unwrap_or("").trim().to_string();
            out.push(Marker {
                url: String::new(),
                author: String::new(),
                custom_color: None,
                id: MarkerId(self.builder.alloc()),
                start,
                duration,
                name,
                comment,
                kind: MarkerKind::Comment,
                color: Label::Forest,
            });
        }
        out
    }
}

fn apply_motion_params(clip: &mut TrackItem, params: &HashMap<String, String>, frame_size: (u32, u32)) {
    if let Some(raw) = params.get("position")
        && let Some((x, y)) = parse_vec2_param(raw, frame_size)
    {
        set_param(clip, "motion", "position", Param::new(ParamValue::Vec2(Vec2::new(x, y))));
    }
    if let Some(raw) = params.get("anchor point")
        && let Some((x, y)) = parse_vec2_param(raw, frame_size)
    {
        set_param(clip, "motion", "anchor", Param::new(ParamValue::Vec2(Vec2::new(x, y))));
    }
    if let Some(raw) = params.get("scale")
        && let Some(v) = parse_keyframe_scalar(raw)
    {
        set_param(clip, "motion", "scale", Param::new(ParamValue::Float(v.clamp(0.0, 10000.0))));
    }
    if let Some(raw) = params.get("scale width")
        && let Some(v) = parse_keyframe_scalar(raw)
    {
        set_param(clip, "motion", "scale_width", Param::new(ParamValue::Float(v.clamp(0.0, 10000.0))));
        set_param(clip, "motion", "uniform_scale", Param::new(ParamValue::Bool(false)));
    }
    if let Some(raw) = params.get("rotation")
        && let Some(v) = parse_keyframe_scalar(raw)
    {
        set_param(clip, "motion", "rotation", Param::new(ParamValue::Float(v)));
    }
}

fn apply_opacity_params(clip: &mut TrackItem, params: &HashMap<String, String>) {
    if let Some(raw) = params.get("opacity")
        && let Some(v) = parse_keyframe_scalar(raw)
    {
        set_param(clip, "opacity", "opacity", Param::new(ParamValue::Float(v.clamp(0.0, 100.0))));
    }
}

fn apply_volume_params(clip: &mut TrackItem, params: &HashMap<String, String>) {
    if let Some(raw) = params.get("level")
        && let Some(v) = parse_keyframe_scalar(raw)
    {
        // `.prproj` stores volume level as linear amplitude (1.0 = 0 dB, 0.5 = -6 dB).
        let db = gain_to_db(v.max(0.0)).clamp(-287.5, 15.0);
        set_param(clip, "volume", "level", Param::new(ParamValue::Float(db)));
    }
}

/// Extract the value token from a `.prproj` `StartKeyframe` (e.g. `"-91445760000000000,100,0,0,0,0,0,0"`)
/// or a plain scalar string (`"100"`).
fn parse_keyframe_scalar(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if let Some(v) = trimmed.parse::<f64>().ok().filter(|v| v.is_finite()) {
        return Some(v);
    }
    let mut parts = trimmed.split(',');
    let _time = parts.next()?;
    let val = parts.next()?.trim().parse::<f64>().ok()?;
    val.is_finite().then_some(val)
}

/// Extract a 2D point from either `"time,x:y,..."` (normalized 0..1 or pixel coords) or `"x,y"`.
fn parse_vec2_param(raw: &str, frame_size: (u32, u32)) -> Option<(f64, f64)> {
    let trimmed = raw.trim();
    let pair = trimmed.split(',').nth(1).filter(|s| s.contains(':')).unwrap_or(trimmed);
    let (xs, ys) = pair.split_once(':').or_else(|| trimmed.split_once(','))?;
    let x = xs.trim().parse::<f64>().ok()?;
    let y = ys.trim().parse::<f64>().ok()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    if (-2.0..=2.0).contains(&x) && (-2.0..=2.0).contains(&y) && pair.contains(':') {
        return Some((x * frame_size.0 as f64, y * frame_size.1 as f64));
    }
    Some((x, y))
}

fn child_elem<'a, 'input>(node: Node<'a, 'input>, tag: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|n| n.is_element() && n.tag_name().name() == tag)
}

fn child_text<'a, 'input>(node: Node<'a, 'input>, tag: &str) -> Option<&'a str> {
    child_elem(node, tag).and_then(|c| c.text())
}

fn project_item_name<'a, 'input>(node: Node<'a, 'input>) -> Option<&'a str> {
    child_elem(node, "ProjectItem")
        .and_then(|pi| child_text(pi, "Name"))
        .or_else(|| child_text(node, "Name"))
        .filter(|s| !s.is_empty())
}

fn parse_ticks(raw: Option<&str>) -> Option<Tick> {
    let s = raw?.trim();
    let v = s.parse::<i64>().ok()?;
    Some(Tick(v))
}

fn parse_bool(raw: Option<&str>) -> bool {
    raw.is_some_and(|s| matches!(s.trim(), "true" | "True" | "1"))
}

fn parse_frame_rect(raw: &str) -> Option<(u32, u32)> {
    let mut parts = raw.split(',').map(|s| s.trim().parse::<i64>().ok());
    let x0 = parts.next()??;
    let y0 = parts.next()??;
    let x1 = parts.next()??;
    let y1 = parts.next()??;
    let w = (x1 - x0).max(0) as u32;
    let h = (y1 - y0).max(0) as u32;
    (w > 0 && h > 0).then_some((w, h))
}

/// Convert ticks-per-frame (e.g. `10584000000` for 24 fps, `8475667200` for 29.97 fps) into a `FrameRate`.
fn parse_tick_rate(raw: &str) -> Option<FrameRate> {
    let tpf = raw.trim().parse::<i64>().ok()?;
    if tpf <= 0 {
        return None;
    }
    let fps = TICKS_PER_SECOND as f64 / tpf as f64;
    if !fps.is_finite() || fps <= 0.0 || fps > 1000.0 {
        return None;
    }
    for common in FrameRate::COMMON {
        if (common.as_f64() - fps).abs() < 1e-2 {
            return Some(common);
        }
    }
    let rounded = fps.round() as i64;
    if rounded > 0 && (fps - rounded as f64).abs() < 1e-3 {
        return Some(FrameRate::new(rounded, 1));
    }
    Some(FrameRate::new((fps * 1000.0).round() as i64, 1000))
}

fn parse_audio_rate(raw: &str) -> Option<u32> {
    let v = raw.trim().parse::<i64>().ok()?;
    if v <= 0 {
        return None;
    }
    // Either ticks-per-sample (e.g. 5292000 for 48 kHz) or direct Hz (48000).
    if v > 500_000 {
        let hz = (TICKS_PER_SECOND / v) as u32;
        (8_000..=384_000).contains(&hz).then_some(hz)
    } else {
        let hz = v as u32;
        (8_000..=384_000).contains(&hz).then_some(hz)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use lantern_film_project::{BinEntry, ParamValue};
    use lantern_film_time::{FrameRate, TICKS_PER_SECOND, Tick};

    use crate::{Format, ImportOptions, Report, detect, import_with};

    #[test]
    fn deeply_nested_and_huge_documents_are_refused() {
        let deep = format!("<PremiereData>{}{}</PremiereData>", "<a>".repeat(5000), "</a>".repeat(5000));
        assert!(import_with(deep.as_bytes(), Format::Prproj, &ImportOptions::default()).is_err());
        let wide = format!("<PremiereData>{}</PremiereData>", "<a/>".repeat(1_100_000));
        assert!(import_with(wide.as_bytes(), Format::Prproj, &ImportOptions::default()).is_err());
    }

    const SAMPLE_PRPROJ: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<PremiereData Version="3">
  <Project ObjectID="1">
    <RootProjectItem ObjectURef="root-bin"/>
  </Project>
  <RootProjectItem ObjectUID="root-bin">
    <Items>
      <Item Index="0" ObjectURef="bin-footage"/>
    </Items>
  </RootProjectItem>
  <BinProjectItem ObjectUID="bin-footage">
    <ProjectItem><Name>Camera A</Name></ProjectItem>
    <Items>
      <Item Index="0" ObjectURef="cpi-1"/>
    </Items>
  </BinProjectItem>
  <ClipProjectItem ObjectUID="cpi-1">
    <ProjectItem><Name>Shot 01</Name></ProjectItem>
    <MasterClip ObjectURef="mc-1"/>
  </ClipProjectItem>
  <MasterClip ObjectUID="mc-1">
    <Name>Shot 01</Name>
    <Clips><Clip ObjectRef="vc-1"/></Clips>
  </MasterClip>
  <Media ObjectUID="media-1">
    <ActualMediaFilePath>footage/shot01.mov</ActualMediaFilePath>
    <Title>shot01.mov</Title>
    <Duration>2540160000000</Duration>
    <VideoStream ObjectRef="vs-1"/>
    <AudioStream ObjectRef="as-1"/>
  </Media>
  <VideoStream ObjectID="vs-1">
    <FrameRect>0,0,1920,1080</FrameRect>
    <FrameRate>10584000000</FrameRate>
  </VideoStream>
  <AudioStream ObjectID="as-1">
    <FrameRate>5292000</FrameRate>
    <Channels>2</Channels>
  </AudioStream>
  <VideoMediaSource ObjectID="vms-1">
    <Media ObjectURef="media-1"/>
  </VideoMediaSource>
  <VideoClip ObjectID="vc-1">
    <Clip>
      <Source ObjectRef="vms-1"/>
      <InPoint>254016000000</InPoint>
      <OutPoint>762048000000</OutPoint>
    </Clip>
  </VideoClip>
  <SubClip ObjectID="sc-1">
    <Name>Shot 01 Cut</Name>
    <MasterClip ObjectURef="mc-1"/>
    <Clip ObjectRef="vc-1"/>
  </SubClip>
  <Sequence ObjectUID="seq-1">
    <Name>Main Edit</Name>
    <Markers ObjectRef="seq-markers"/>
    <TrackGroups>
      <TrackGroup><Second ObjectRef="vtg-1"/></TrackGroup>
      <TrackGroup><Second ObjectRef="atg-1"/></TrackGroup>
    </TrackGroups>
  </Sequence>
  <Markers ObjectID="seq-markers">
    <Markers>
      <Marker>
        <StartTime>254016000000</StartTime>
        <Duration>0</Duration>
        <Name>Intro</Name>
        <Comment>Start title here</Comment>
      </Marker>
    </Markers>
  </Markers>
  <VideoTrackGroup ObjectID="vtg-1">
    <FrameRect>0,0,1920,1080</FrameRect>
    <FrameRate>10584000000</FrameRate>
    <Tracks><Track ObjectRef="vtrack-1"/></Tracks>
  </VideoTrackGroup>
  <AudioTrackGroup ObjectID="atg-1">
    <FrameRate>5292000</FrameRate>
    <Tracks><Track ObjectRef="atrack-1"/></Tracks>
  </AudioTrackGroup>
  <VideoClipTrack ObjectID="vtrack-1">
    <ClipTrack><Track><Name>V1 Main</Name></Track></ClipTrack>
    <ClipItems>
      <TrackItems>
        <TrackItem ObjectRef="vti-1"/>
        <TrackItem ObjectRef="vti-2"/>
      </TrackItems>
      <TransitionItems>
        <TransitionItem ObjectRef="vtr-1"/>
      </TransitionItems>
    </ClipItems>
  </VideoClipTrack>
  <VideoClipTrackItem ObjectID="vti-1">
    <ClipTrackItem>
      <TrackItem><Start>0</Start><End>508032000000</End></TrackItem>
      <SubClip ObjectRef="sc-1"/>
      <ComponentOwner><Components ObjectRef="vchain-1"/></ComponentOwner>
    </ClipTrackItem>
  </VideoClipTrackItem>
  <VideoClipTrackItem ObjectID="vti-2">
    <ClipTrackItem>
      <TrackItem><Start>508032000000</Start><End>1016064000000</End></TrackItem>
      <SubClip ObjectRef="sc-1"/>
    </ClipTrackItem>
  </VideoClipTrackItem>
  <VideoTransitionTrackItem ObjectID="vtr-1">
    <TransitionTrackItem>
      <TrackItem><Start>482630400000</Start><End>533433600000</End></TrackItem>
      <TransitionName>Cross Dissolve</TransitionName>
    </TransitionTrackItem>
  </VideoTransitionTrackItem>
  <VideoComponentChain ObjectID="vchain-1">
    <Components>
      <Component ObjectRef="comp-motion"/>
      <Component ObjectRef="comp-opacity"/>
      <Component ObjectRef="comp-unknown"/>
    </Components>
  </VideoComponentChain>
  <VideoFilterComponent ObjectID="comp-motion">
    <Component>
      <DisplayName>Motion</DisplayName>
      <MatchName>AE.ADBE Motion</MatchName>
      <Params>
        <Param ObjectRef="p-pos"/>
        <Param ObjectRef="p-scale"/>
        <Param ObjectRef="p-rot"/>
      </Params>
    </Component>
  </VideoFilterComponent>
  <ComponentParam ObjectID="p-pos">
    <Name>Position</Name>
    <StartKeyframe>-91445760000000000,0.5:0.25,0,0,0,0,0,0</StartKeyframe>
  </ComponentParam>
  <ComponentParam ObjectID="p-scale">
    <Name>Scale</Name>
    <StartKeyframe>-91445760000000000,125.0,0,0,0,0,0,0</StartKeyframe>
  </ComponentParam>
  <ComponentParam ObjectID="p-rot">
    <Name>Rotation</Name>
    <StartKeyframe>-91445760000000000,15.0,0,0,0,0,0,0</StartKeyframe>
  </ComponentParam>
  <VideoFilterComponent ObjectID="comp-opacity">
    <Component>
      <DisplayName>Opacity</DisplayName>
      <MatchName>AE.ADBE Opacity</MatchName>
      <Params><Param ObjectRef="p-op"/></Params>
    </Component>
  </VideoFilterComponent>
  <ComponentParam ObjectID="p-op">
    <Name>Opacity</Name>
    <StartKeyframe>-91445760000000000,75.0,0,0,0,0,0,0</StartKeyframe>
  </ComponentParam>
  <VideoFilterComponent ObjectID="comp-unknown">
    <Component>
      <DisplayName>Test Vendor Unknown Effect</DisplayName>
      <MatchName>TEST.UnknownEffect</MatchName>
    </Component>
  </VideoFilterComponent>
  <AudioClipTrack ObjectID="atrack-1">
    <ClipTrack><Track><Name>A1 Dialogue</Name></Track></ClipTrack>
    <ClipItems>
      <TrackItems><TrackItem ObjectRef="ati-1"/></TrackItems>
    </ClipItems>
  </AudioClipTrack>
  <AudioClipTrackItem ObjectID="ati-1">
    <ClipTrackItem>
      <TrackItem><Start>0</Start><End>508032000000</End></TrackItem>
      <SubClip ObjectRef="sc-1"/>
      <ComponentOwner><Components ObjectRef="achain-1"/></ComponentOwner>
    </ClipTrackItem>
  </AudioClipTrackItem>
  <AudioComponentChain ObjectID="achain-1">
    <Components><Component ObjectRef="comp-vol"/></Components>
  </AudioComponentChain>
  <AudioFilterComponent ObjectID="comp-vol">
    <Component>
      <DisplayName>Volume</DisplayName>
      <MatchName>AE.ADBE Volume</MatchName>
      <Params><Param ObjectRef="p-vol"/></Params>
    </Component>
  </AudioFilterComponent>
  <ComponentParam ObjectID="p-vol">
    <Name>Level</Name>
    <StartKeyframe>-91445760000000000,0.5,0,0,0,0,0,0</StartKeyframe>
  </ComponentParam>
</PremiereData>"#;

    fn gzip_bytes(data: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn detects_plain_and_gzipped_prproj() {
        let plain = SAMPLE_PRPROJ.as_bytes();
        let gz = gzip_bytes(plain);
        assert_eq!(detect(plain, None), Some(Format::Prproj));
        assert_eq!(detect(&gz, None), Some(Format::Prproj));
        assert_eq!(detect(&gz, Some("prproj")), Some(Format::Prproj));
        assert_eq!(Format::from_extension("prproj"), Some(Format::Prproj));
    }

    #[test]
    fn imports_bins_tracks_transitions_markers_effects_and_reports_unknowns() {
        let gz = gzip_bytes(SAMPLE_PRPROJ.as_bytes());
        let opts = ImportOptions { base_dir: Some("/projects/show".into()), ..Default::default() };
        let (imported, report) = import_with(&gz, Format::Prproj, &opts).unwrap();

        assert_eq!(imported.sequences.len(), 1);
        let has_bin = imported.project.root.children.iter().any(|e| matches!(e, BinEntry::Bin(b) if b.name == "Camera A"));
        assert!(has_bin, "expected Camera A bin in project root");

        let seq = imported.project.sequence(imported.sequences[0]).unwrap();
        assert_eq!(seq.settings.width, 1920);
        assert_eq!(seq.settings.height, 1080);
        assert_eq!(seq.settings.frame_rate, FrameRate::FPS_24);
        assert_eq!(seq.markers.len(), 1);
        assert_eq!(seq.markers[0].name, "Intro");
        assert_eq!(seq.markers[0].start, Tick(TICKS_PER_SECOND));

        assert_eq!(seq.video_tracks.len(), 1);
        assert_eq!(seq.video_tracks[0].name, "V1 Main");
        assert_eq!(seq.video_tracks[0].items.len(), 2);
        assert_eq!(seq.video_tracks[0].transitions.len(), 1);

        let vclip = &seq.video_tracks[0].items[0];
        assert_eq!(vclip.source_in, Tick(TICKS_PER_SECOND));
        assert_eq!(vclip.duration, Tick(2 * TICKS_PER_SECOND));
        let scale = vclip.effect("motion").and_then(|e| e.param("scale")).unwrap();
        assert_eq!(scale.value, ParamValue::Float(125.0));
        let rot = vclip.effect("motion").and_then(|e| e.param("rotation")).unwrap();
        assert_eq!(rot.value, ParamValue::Float(15.0));
        let pos = vclip.effect("motion").and_then(|e| e.param("position")).unwrap();
        assert_eq!(pos.value, ParamValue::Vec2(lantern_film_geom::Vec2::new(960.0, 270.0)));
        let opacity = vclip.effect("opacity").and_then(|e| e.param("opacity")).unwrap();
        assert_eq!(opacity.value, ParamValue::Float(75.0));

        assert_eq!(seq.audio_tracks.len(), 1);
        assert_eq!(seq.audio_tracks[0].name, "A1 Dialogue");
        let aclip = &seq.audio_tracks[0].items[0];
        let level = aclip.effect("volume").and_then(|e| e.param("level")).unwrap();
        match &level.value {
            ParamValue::Float(db) => assert!((db - (-6.0206)).abs() < 0.05, "expected ~-6 dB, got {db}"),
            other => panic!("unexpected volume param {other:?}"),
        }

        assert!(report.has_warnings());
        assert!(report.mentions("Test Vendor Unknown Effect"));
    }

    #[test]
    fn rejects_invalid_gzip_cleanly() {
        let mut report = Report::default();
        let bad = [0x1f, 0x8b, 0x08, 0x00, 0xff, 0xff];
        let err = super::import(&bad, &ImportOptions::default(), &mut report).unwrap_err();
        assert!(err.to_string().contains("parse error"));
    }

    #[test]
    fn self_referencing_bins_without_uid_import_in_bounded_time() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<PremiereData Version="3">
  <Project ObjectID="1">
    <RootProjectItem ObjectRef="2"/>
  </Project>
  <RootProjectItem ObjectID="2">
    <Items>
      <Item Index="0" ObjectRef="3"/>
    </Items>
  </RootProjectItem>
  <BinProjectItem ObjectID="3">
    <ProjectItem><Name>Loop</Name></ProjectItem>
    <Items>
      <Item Index="0" ObjectRef="3"/>
      <Item Index="1" ObjectRef="3"/>
    </Items>
  </BinProjectItem>
</PremiereData>"#;
        let mut report = Report::default();
        let started = std::time::Instant::now();
        let _ = super::import(xml.as_bytes(), &ImportOptions::default(), &mut report);
        assert!(started.elapsed().as_secs() < 10, "import must finish in bounded time");
        assert!(report.has_warnings());
        assert!(report.mentions("referenced more than once"));
    }
}
