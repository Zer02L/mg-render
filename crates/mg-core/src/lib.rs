//! Shared foundational crate for `mg-render` and `mg-studio`.
//!
//! Contains pure leaf modules with zero GPU, Luau, FFmpeg, or CLI dependencies so downstream
//! workspace crates can depend on stable contracts without pulling in heavy backends.

pub mod common;
pub mod fs_roots;
pub mod geom;
pub mod sha256;
