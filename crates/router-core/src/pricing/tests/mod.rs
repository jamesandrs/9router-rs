use super::*;

mod cost;
mod openrouter;
mod resolve;

pub(super) fn overlay(provider: &str, model: &str, rates: ModelPricing) -> UserPricing {
    UserPricing::from_rows([(provider.to_string(), vec![(model.to_string(), rates)])])
}
