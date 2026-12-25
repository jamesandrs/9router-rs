use super::*;

mod cache;
mod keying;
mod parse;

pub(super) fn synced(body: &str) -> SyncedPricing {
    SyncedPricing::parse_models_dev(body.as_bytes(), 1_767_225_600_000).expect("parse")
}
