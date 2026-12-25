//! OpenCode Zen lane: catalog classification, request transform,
//! identity rotation, and the executor. Endpoints derive from
//! `ZEN_BASE_URL` / `ZEN_LISTING_BASE_URL` in the crate root.

pub mod catalog;
pub mod executor;
pub mod identity;
pub mod transform;
