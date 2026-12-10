// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Lossless JPEG (T.81 process 14) decoding for DNG, using the shared line-restart decoder.

use crate::{Error, Result};
pub use lantern_raw::ljpeg_lines::{Decoded, predict};

/// Decode a lossless JPEG stream, capping the total number of samples.
pub fn decode(data: &[u8], max_samples: usize) -> Result<Decoded> {
    lantern_raw::ljpeg_lines::decode(data, max_samples).map_err(|e| match e {
        lantern_raw::ljpeg_lines::Error::Truncated => Error::Truncated,
        lantern_raw::ljpeg_lines::Error::TooLarge => Error::TooLarge,
        lantern_raw::ljpeg_lines::Error::Malformed(s) => Error::Malformed(s),
        lantern_raw::ljpeg_lines::Error::Unsupported(s) => Error::Unsupported(s),
    })
}
