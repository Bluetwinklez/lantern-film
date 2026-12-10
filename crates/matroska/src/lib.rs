// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Matroska (MKV) and WebM demuxer and muxer: a re-export of [`lantern_media::matroska`] from
//! lantern-libs. Supported elements and limitations are in the lantern-media README.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub use lantern_media::matroska::*;
