use super::store::Store;
use super::types::UsageStats;
use super::tz::{parse_day_start, window_start};

impl Store {
    #[must_use]
    pub fn stats(&self, window: &str, now_ms: i64) -> UsageStats {
        let start = window_start(&self.tz, window, now_ms);
        let mut stats = UsageStats::default();
        let mut duration_ms: i64 = 0;
        for (day, bucket) in &self.days {
            match parse_day_start(&self.tz, day) {
                Some(day_start) => {
                    if day_start < start {
                        continue;
                    }
                }
                None => {
                    if start > 0 {
                        continue;
                    }
                }
            }
            stats.total_requests = stats.total_requests.wrapping_add(bucket.requests);
            stats.ok_requests = stats.ok_requests.wrapping_add(bucket.ok);
            stats.error_requests = stats.error_requests.wrapping_add(bucket.error);
            stats.total_input_tokens = stats.total_input_tokens.wrapping_add(bucket.input_tokens);
            stats.total_output_tokens =
                stats.total_output_tokens.wrapping_add(bucket.output_tokens);
            stats.total_cached_tokens =
                stats.total_cached_tokens.wrapping_add(bucket.cached_tokens);
            stats.total_tokens_saved = stats.total_tokens_saved.wrapping_add(bucket.tokens_saved);
            stats.total_cost += bucket.cost;
            stats.failover_count = stats.failover_count.wrapping_add(bucket.failover);
            duration_ms = duration_ms.wrapping_add(bucket.duration_ms);
            for (model, activity) in &bucket.per_model {
                let target = stats.per_model.entry(model.clone()).or_default();
                target.requests = target.requests.wrapping_add(activity.requests);
                target.ok = target.ok.wrapping_add(activity.ok);
                target.input_tokens = target.input_tokens.wrapping_add(activity.input_tokens);
                target.output_tokens = target.output_tokens.wrapping_add(activity.output_tokens);
                target.cached_tokens = target.cached_tokens.wrapping_add(activity.cached_tokens);
                target.cost += activity.cost;
            }
            for (upstream, activity) in &bucket.per_upstream {
                let target = stats.per_upstream.entry(upstream.clone()).or_default();
                target.requests = target.requests.wrapping_add(activity.requests);
                target.ok = target.ok.wrapping_add(activity.ok);
                target.cost += activity.cost;
            }
        }
        if stats.total_requests > 0 {
            #[allow(clippy::cast_precision_loss)] // Go float64 division
            let avg = (duration_ms as f64 / stats.total_requests as f64).round();
            #[allow(clippy::cast_possible_truncation)] // Go int64(float64)
            {
                stats.avg_duration_ms = avg as i64;
            }
        }
        stats
    }
}
