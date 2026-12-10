// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! # lantern-film-automation
//!
//! The Lantern Film MCP server (official `rmcp` SDK, stdio transport).
//!
//! The stdio server drives a project-scoped [`lantern_film_engine::Session`] with an audited
//! command set, project/sequence inspection and PNG previews. The separate [`BridgeClient`]
//! implements the trusted desktop JSON-lines protocol used by the ordinary CLI.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod bridge;
pub mod long_job;
mod scope;
pub mod server;

pub use bridge::BridgeClient;
pub use scope::ProjectScope;
pub use server::LanternFilmMcp;

#[derive(Debug, thiserror::Error)]
pub enum AutomationError {
    #[error("{0}")]
    BadRequest(String),
    #[error(transparent)]
    Engine(#[from] lantern_film_engine::EngineError),
    #[error("bridge: {0}")]
    Bridge(String),
    #[error("app: {0}")]
    App(String),
    #[error("{0}")]
    Other(String),
}

/// Encode RGBA8 as PNG, downscaled so the longest side is at most `max_side` (0 = no limit).
pub fn png_rgba(w: u32, h: u32, rgba: Vec<u8>, max_side: u32) -> Result<Vec<u8>, AutomationError> {
    let mut img = image::RgbaImage::from_raw(w, h, rgba).ok_or_else(|| AutomationError::Other("bad image".into()))?;
    if max_side > 0 && w.max(h) > max_side {
        let s = max_side as f32 / w.max(h) as f32;
        img = image::imageops::resize(&img, ((w as f32 * s) as u32).max(1), ((h as f32 * s) as u32).max(1), image::imageops::FilterType::Triangle);
    }
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| AutomationError::Other(e.to_string()))?;
    Ok(out.into_inner())
}
