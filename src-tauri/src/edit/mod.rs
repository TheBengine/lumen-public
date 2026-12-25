//! Image editing: recipes rendered in Rust and written as new files.

pub mod adjust;
pub mod auto;
pub mod colour;
pub mod curve;
pub mod encode;
pub mod export;
pub mod geometry;
pub mod histogram;
pub mod lossless;
mod jxl_ffi;
pub mod metadata;
pub mod output;
pub mod presets;
pub mod recipe;
pub mod render;
pub mod source;
pub mod straighten;

/// Threads one full-resolution render may use on its own: all cores but one (for the UI).
pub fn available_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).saturating_sub(1).max(1)
}
