// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Golden-image tests for Lantern Film's renderer (test-only crate; the library is empty).
//!
//! `tests/golden.rs` builds small procedural projects (no media files), renders one frame of each
//! through the CPU reference compositor (`lantern-film-render`) and compares it with a committed PNG
//! in `goldens/` using `lantern_film_testkit::golden`. The same scenes are composited on the GPU
//! (`lantern-film-gpu`) when an adapter is available and compared with the CPU result.
//!
//! Regenerate references with `LANTERN_FILM_BLESS=1 cargo test -p lantern-film-golden`.
