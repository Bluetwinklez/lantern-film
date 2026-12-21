// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! The container + codec hub.
//!
//! - [`VideoDecoder`]: the trait every video codec implements (our own H.264/HEVC/VP9/ProRes/…, MJPEG, and
//!   OS hardware decoders registered by the platform layer). Factories are tried in registration
//!   order, so a hardware decoder can take precedence over the pure-Rust one.
//! - [`Mp4Source`]: a [`MediaSource`](lantern_film_media::MediaSource) over MP4/MOV using
//!   `lantern-film-isobmff`: GOP-aware random access (seek to the preceding sync sample and decode
//!   forward, caching every decoded frame of the GOP), sequential fast path for playback, and
//!   packet-cached audio decoding.
//! - [`MkvSource`], [`MxfSource`] (OP1a / OP-Atom: AVC, MPEG-2 incl. D-10 / XDCAM, VC-3, ProRes,
//!   PCM) and [`OggSource`] (Ogg Opus with granule-position seeking, Ogg Vorbis): the same
//!   GOP-aware video access and packet-cached audio.
//! - [`MpegSource`]: MPEG-2 transport streams (`.ts`, `.m2ts`, `.mts`), program streams (`.mpg`,
//!   `.vob`, `.mod`) and MPEG-1/2 video elementary streams: MPEG-1/2, H.264 and HEVC video; MPEG
//!   audio, AAC (ADTS / LATM), AC-3 and LPCM.
//! - [`AviSource`]: AVI (OpenDML included): Motion JPEG, H.264, HEVC and uncompressed video; PCM,
//!   MP3 / MP2 and AC-3 audio.
//! - [`AudioFileSource`]: standalone compressed audio files (MP3, FLAC, AIFF, …).
//! - [`Y4mSource`]: uncompressed YUV4MPEG2 (`.y4m`) video, frames read on demand.
//! - [`openers`]: the openers to register with the engine's media pool.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod apv;
pub mod audio;
pub mod avi;
pub mod gop;
pub mod hw;
mod hw_frame;
pub mod mkv;
pub mod mp4;
pub mod mpeg;
pub mod mxf;
pub mod ogg;
mod stream_color;
pub mod video;
mod webm_alpha;
pub mod y4m;

use std::sync::{Arc, RwLock};

/// Most bytes a format probe reads from one sample or packet: headers sit at the start, and a
/// container header can claim a sample of any size (up to 4 GiB).
pub(crate) const PROBE_BYTES: usize = 64 * 1024;

/// `len` bytes at `offset`, at most [`PROBE_BYTES`] of them.
pub(crate) fn read_probe(reader: &dyn lantern_film_media::reader::ByteReader, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    lantern_film_media::reader::read_range(reader, offset, len.min(PROBE_BYTES))
}

/// Most bytes of a raw MPEG elementary stream opened into memory (it is read whole to index it).
pub(crate) const MAX_ES_BYTES: u64 = 512 << 20;

pub use apv::ApvSource;
pub use audio::AudioFileSource;
pub use avi::AviSource;
pub use gop::{FRAME_BUDGET, GopStats, cached_bytes, gop_stats, live_decoders, release_idle};
pub use mkv::MkvSource;
pub use mp4::Mp4Source;
pub use mpeg::MpegSource;
pub use mxf::MxfSource;
pub use ogg::OggSource;
pub use video::{DecodedFrame, VideoDecoder, VideoDecoderFactory};
pub use y4m::Y4mSource;

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("unsupported codec: {0}")]
    Unsupported(String),
    #[error("decode error: {0}")]
    Decode(String),
    #[error("container: {0}")]
    Container(String),
    /// The frame is no longer wanted (`lantern_film_media::cancel`).
    #[error("cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, CodecError>;

impl From<CodecError> for lantern_film_media::MediaError {
    fn from(e: CodecError) -> Self {
        match e {
            CodecError::Unsupported(s) => lantern_film_media::MediaError::Unsupported(s),
            CodecError::Cancelled => lantern_film_media::MediaError::Cancelled,
            other => lantern_film_media::MediaError::Decode(other.to_string()),
        }
    }
}

/// Our own (pure-Rust) decoders, in the order they are tried.
const BUILTIN_FACTORIES: [VideoDecoderFactory; 11] = [
    video::h264_factory,
    video::hevc_factory,
    video::vp8_factory,
    video::vp9_factory,
    video::av1_factory,
    video::apv_factory,
    video::prores_factory,
    video::dnx_factory,
    video::mjpeg_factory,
    video::mpeg2_factory,
    video::raw_factory,
];

fn factories() -> &'static RwLock<Vec<VideoDecoderFactory>> {
    static F: std::sync::OnceLock<RwLock<Vec<VideoDecoderFactory>>> = std::sync::OnceLock::new();
    F.get_or_init(|| RwLock::new(BUILTIN_FACTORIES.to_vec()))
}

/// Register a video decoder factory (tried before previously registered ones).
pub fn register_video_decoder(f: VideoDecoderFactory) {
    let mut g = factories().write().unwrap_or_else(|e| e.into_inner());
    if !g.iter().any(|x| std::ptr::fn_addr_eq(*x, f)) {
        g.insert(0, f);
    }
}

/// Whether `f` is among the registered video decoder factories (startup diagnostics, tests).
pub fn video_decoder_registered(f: VideoDecoderFactory) -> bool {
    factories().read().unwrap_or_else(|e| e.into_inner()).iter().any(|x| std::ptr::fn_addr_eq(*x, f))
}

/// Create a decoder for a sample entry.
pub fn make_video_decoder(entry: &lantern_film_isobmff::SampleEntry) -> Result<Box<dyn VideoDecoder>> {
    let g = factories().read().unwrap_or_else(|e| e.into_inner());
    for f in g.iter() {
        if let Some(r) = f(entry) {
            return r;
        }
    }
    Err(CodecError::Unsupported(format!("no decoder for {} video", undecodable_codec(entry))))
}

/// Create one of our own (software) decoders for a sample entry, skipping registered factories:
/// what a hardware decoder falls back to when it fails mid-stream.
pub fn software_video_decoder(entry: &lantern_film_isobmff::SampleEntry) -> Result<Box<dyn VideoDecoder>> {
    for f in BUILTIN_FACTORIES {
        if let Some(r) = f(entry) {
            return r;
        }
    }
    Err(CodecError::Unsupported(format!("no decoder for {} video", undecodable_codec(entry))))
}

/// The codec a "no decoder" error names: the short codec name, or for a sample entry the parser
/// keeps as `Unknown`, the label probe shows, so the message reads "no decoder for Apple
/// Intermediate Codec video" rather than "no decoder for unknown video" (#3646).
fn undecodable_codec(entry: &lantern_film_isobmff::SampleEntry) -> String {
    match &entry.codec {
        c @ lantern_film_isobmff::CodecConfig::Unknown { .. } => mp4::codec_label(c),
        c => c.name().to_string(),
    }
}

/// Openers for the engine's media pool (MP4/MOV, Matroska/WebM, MXF, Ogg Opus/Vorbis, MPEG TS/PS and
/// MPEG-1/2 video elementary streams, APV raw bitstreams, YUV4MPEG2, standalone audio).
pub fn openers() -> Vec<lantern_film_media::Opener> {
    vec![mp4::opener, mkv::opener, mxf::opener, ogg::opener, mpeg::opener, apv::opener, avi::opener, y4m::opener, audio::opener]
}

fn reader_registry() -> &'static RwLock<Vec<lantern_film_media::ReaderOpener>> {
    static R: std::sync::OnceLock<RwLock<Vec<lantern_film_media::ReaderOpener>>> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        RwLock::new(vec![
            mp4::reader_opener,
            mkv::reader_opener,
            mxf::reader_opener,
            ogg::reader_opener,
            mpeg::reader_opener,
            apv::reader_opener,
            y4m::reader_opener,
            avi::reader_opener,
        ])
    })
}

/// Openers that read containers through a [`lantern_film_media::ByteReader`] (index now, samples on
/// demand) instead of the whole file, in the order they are tried.
pub fn reader_openers() -> Vec<lantern_film_media::ReaderOpener> {
    reader_registry().read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Register a reader opener tried before the built-in ones (platform media sources such as the
/// web app's WebCodecs-decoded MP4).
pub fn register_reader_opener(f: lantern_film_media::ReaderOpener) {
    let mut g = reader_registry().write().unwrap_or_else(|e| e.into_inner());
    if !g.iter().any(|x| std::ptr::fn_addr_eq(*x, f)) {
        g.insert(0, f);
    }
}

/// A media reader as the demuxers' byte source. The ISO BMFF and Matroska demuxers share one
/// `ByteSource` trait (lantern-media), so one impl serves both.
#[derive(Clone)]
pub(crate) struct Src(pub lantern_film_media::SharedReader);

impl lantern_film_isobmff::ByteSource for Src {
    fn len(&self) -> u64 {
        self.0.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        self.0.read_at(offset, buf)
    }
}

/// Convenience: an `Arc` media source from bytes (tries MP4/MOV then audio files).
pub fn open_bytes(name: &str, bytes: Arc<[u8]>) -> std::result::Result<lantern_film_media::SharedSource, lantern_film_media::MediaError> {
    lantern_film_media::open_bytes(name, bytes, &openers())
}

#[cfg(test)]
mod audio_timing_tests;
#[cfg(test)]
mod avi_tests;
#[cfg(test)]
mod mjpeg_tests;
#[cfg(test)]
mod rounded_pts_tests;
#[cfg(test)]
mod stream_color_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod probe_bound_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A reader that claims 4 GiB and records the largest read asked of it.
    struct Claim(AtomicUsize);

    impl lantern_film_media::reader::ByteReader for Claim {
        fn len(&self) -> u64 {
            4 << 30
        }
        fn read_at(&self, _offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
            self.0.fetch_max(buf.len(), Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn a_header_claiming_a_4_gib_sample_reads_at_most_64_kib() {
        let reader = Claim(AtomicUsize::new(0));
        let got = read_probe(&reader, 0, 4 << 30).unwrap();
        assert_eq!(got.len(), PROBE_BYTES);
        assert_eq!(reader.0.load(Ordering::SeqCst), 64 * 1024);
    }

    #[test]
    fn a_small_sample_is_read_whole() {
        let reader = Claim(AtomicUsize::new(0));
        assert_eq!(read_probe(&reader, 0, 100).unwrap().len(), 100);
    }

    #[test]
    fn the_elementary_stream_cap_is_below_the_probe_hazard() {
        assert!(MAX_ES_BYTES <= 1 << 30);
    }
}
