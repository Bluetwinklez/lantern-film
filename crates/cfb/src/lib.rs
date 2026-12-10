// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Compatibility facade for the shared `lantern-cfb` reader and writer.
//! AAF application mapping stays in `lantern-film-interchange`; all CFB format logic lives upstream.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub use lantern_cfb::*;

#[cfg(test)]
mod tests;
