// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! ISO BMFF (MP4) and QuickTime (MOV) demuxer and muxer: a re-export of
//! [`lantern_media::isobmff`] from lantern-libs. Supported boxes and limitations are in the
//! lantern-media README.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub use lantern_media::isobmff::*;
