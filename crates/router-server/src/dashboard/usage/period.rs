use crate::activity::{Tz, civil_from_days, day_start_of, days_from_civil, local_civil};

use super::mapping::{ALL_USAGE_DAYS, DAY_MS, HOUR_MS, MAX_WINDOW_HOURS};

// ---------- period resolution ----------

/// `usagePeriodCount`: a positive `<n><unit>` count, no sign or
/// decimal part (Go `strconv.Atoi` also accepts a leading `+`).
pub(super) fn period_count(raw: &str, unit: char) -> Option<i64> {
    let digits = raw.strip_suffix(unit)?;
    if digits.is_empty() {
        return None;
    }
    let n: i64 = digits.parse().ok()?;
    (n > 0).then_some(n)
}

pub(super) enum StatsWindow {
    /// Raw-history window starting at this instant (ms).
    Since(i64),
    /// Daily-rollup window: the most recent `days` day-rows.
    Daily(i64),
}

/// `resolveUsagePeriod`. Empty defaults to `today`; unknown
/// input falls back to the 7-day daily window.
pub(super) fn resolve_stats_window(raw: &str, now_ms: i64, tz: &Tz) -> StatsWindow {
    let raw = if raw.is_empty() { "today" } else { raw };
    match raw {
        "today" => return StatsWindow::Since(day_start_of(tz, now_ms)),
        "24h" => return StatsWindow::Since(now_ms - 24 * HOUR_MS),
        "month" => {
            let (year, month, _) = local_civil(tz, now_ms);
            return StatsWindow::Since(tz.day_start_ms(year, month, 1));
        }
        "all" => return StatsWindow::Daily(ALL_USAGE_DAYS),
        _ => {}
    }
    if let Some(n) = period_count(raw, 'd') {
        return StatsWindow::Daily(n);
    }
    if let Some(n) = period_count(raw, 'h') {
        return StatsWindow::Since(now_ms.saturating_sub(n.saturating_mul(HOUR_MS)));
    }
    StatsWindow::Daily(7)
}

#[derive(Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools)] // mirrors usageStatsViews
pub(super) struct Views {
    pub(super) model: bool,
    pub(super) account: bool,
    pub(super) api_key: bool,
    pub(super) endpoint: bool,
}

/// `parseUsageStatsViews`: empty means every breakdown, `none`
/// means totals only (byProvider is always built), unknown
/// names are ignored.
pub(super) fn parse_views(raw: Option<&str>) -> Views {
    let Some(raw) = raw.filter(|raw| !raw.trim().is_empty()) else {
        return Views {
            model: true,
            account: true,
            api_key: true,
            endpoint: true,
        };
    };
    let mut views = Views::default();
    for name in raw.split(',') {
        match name.trim() {
            "none" => return Views::default(),
            "model" => views.model = true,
            "account" => views.account = true,
            "apiKey" => views.api_key = true,
            "endpoint" => views.endpoint = true,
            _ => {}
        }
    }
    views
}

/// A resolved `analyticsrange.Window`: inclusive cutoff (ms,
/// truncated to the second) or unbounded, plus its hour width.
pub(super) struct AnalyticsWindow {
    pub(super) cutoff_ms: Option<i64>,
    // Width in hours, kept for parity with
    // `analyticsrange.Window.Hours`; no view reads it yet.
    #[allow(dead_code)]
    pub(super) hours: i64,
}

impl AnalyticsWindow {
    pub(super) fn label(&self, requested: &str) -> String {
        if self.cutoff_ms.is_none() {
            "all".to_string()
        } else {
            requested.to_string()
        }
    }
}

fn analytics_bounded(now_ms: i64, cutoff_ms: i64) -> AnalyticsWindow {
    let cutoff_ms = cutoff_ms.div_euclid(1000) * 1000;
    let hours = ((now_ms - cutoff_ms) / HOUR_MS + 1).min(MAX_WINDOW_HOURS);
    AnalyticsWindow {
        cutoff_ms: Some(cutoff_ms),
        hours,
    }
}

/// `analyticsrange.count`: positive count, clamped to the
/// ceiling rather than rejected.
fn analytics_count(raw: &str, unit: char) -> Option<i64> {
    let digits = raw.strip_suffix(unit)?;
    if digits.len() + 1 < 2 {
        return None;
    }
    let n: i64 = digits.parse().ok()?;
    (n > 0).then(|| n.min(MAX_WINDOW_HOURS))
}

/// `analyticsrange.Resolve`: case-insensitive, trimmed;
/// unrecognised input falls back to 24h. Unlike the stats
/// resolver, `<n>d` here is a rolling window, not daily rows.
pub(super) fn resolve_analytics_window(raw: &str, now_ms: i64, tz: &Tz) -> AnalyticsWindow {
    let raw = raw.trim().to_lowercase();
    match raw.as_str() {
        "" | "24h" => return analytics_bounded(now_ms, now_ms - 24 * HOUR_MS),
        "today" => return analytics_bounded(now_ms, day_start_of(tz, now_ms)),
        "month" => {
            let (year, month, _) = local_civil(tz, now_ms);
            return analytics_bounded(now_ms, tz.day_start_ms(year, month, 1));
        }
        "7d" => return analytics_bounded(now_ms, now_ms - 7 * DAY_MS),
        "30d" => return analytics_bounded(now_ms, now_ms - 30 * DAY_MS),
        "60d" => return analytics_bounded(now_ms, now_ms - 60 * DAY_MS),
        "all" => {
            return AnalyticsWindow {
                cutoff_ms: None,
                hours: 0,
            };
        }
        _ => {}
    }
    if let Some(n) = analytics_count(&raw, 'd') {
        return analytics_bounded(now_ms, now_ms.saturating_sub(n.saturating_mul(DAY_MS)));
    }
    if let Some(n) = analytics_count(&raw, 'h') {
        return analytics_bounded(now_ms, now_ms.saturating_sub(n.saturating_mul(HOUR_MS)));
    }
    analytics_bounded(now_ms, now_ms - 24 * HOUR_MS)
}

/// Local calendar arithmetic (`time.AddDate(0, 0, -days)`):
/// the same local time-of-day `days` calendar days earlier.
pub(super) fn add_local_days(tz: &Tz, ts_ms: i64, days: i64) -> i64 {
    let (year, month, day) = local_civil(tz, ts_ms);
    let start = tz.day_start_ms(year, month, day);
    let time_of_day = ts_ms - start;
    let (y, m, d) = civil_from_days(days_from_civil(year, month, day) + days);
    tz.day_start_ms(y, m, d) + time_of_day
}
