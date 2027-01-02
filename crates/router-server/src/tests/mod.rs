//! Crate-root integration-style tests over the actix app,
//! split by surface; [`support`] holds the shared harness.

mod auth;
mod custom;
mod dashboard;
mod forward;
mod gate;
mod smart;
pub(crate) mod support;
mod totp;
mod warp_rotation;
