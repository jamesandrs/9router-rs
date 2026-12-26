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

/// `usageStatsViews` breakdown selection as bits.
#[derive(Clone, Copy, Default)]
pub(super) struct Views(u8);

impl Views {
    pub(super) const MODEL: Self = Self(1 << 0);
    pub(super) const ACCOUNT: Self = Self(1 << 1);
    pub(super) const API_KEY: Self = Self(1 << 2);
    pub(super) const ENDPOINT: Self = Self(1 << 3);

    pub(super) fn all() -> Self {
        Self(Self::MODEL.0 | Self::ACCOUNT.0 | Self::API_KEY.0 | Self::ENDPOINT.0)
    }

    pub(super) fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }

    pub(super) fn model(self) -> bool {
        self.0 & Self::MODEL.0 != 0
    }

    pub(super) fn account(self) -> bool {
        self.0 & Self::ACCOUNT.0 != 0
    }

    pub(super) fn api_key(self) -> bool {
        self.0 & Self::API_KEY.0 != 0
    }

    pub(super) fn endpoint(self) -> bool {
        self.0 & Self::ENDPOINT.0 != 0
    }
}

/// `parseUsageStatsViews`: empty means every breakdown, `none`
/// means totals only (byProvider is always built), unknown
/// names are ignored.
pub(super) fn parse_views(raw: Option<&str>) -> Views {
    let Some(raw) = raw.filter(|raw| !raw.trim().is_empty()) else {
        return Views::all();
    };
    let mut views = Views::default();
    for name in raw.split(',') {
        match name.trim() {
            "none" => return Views::default(),
            "model" => views.insert(Views::MODEL),
            "account" => views.insert(Views::ACCOUNT),
            "apiKey" => views.insert(Views::API_KEY),
            "endpoint" => views.insert(Views::ENDPOINT),
            _ => {}
        }
    }
    views
}

/// A resolved `analyticsrange.Window`: inclusive cutoff (ms,
/// truncated to the second) or unbounded.
pub(super) struct AnalyticsWindow {
    pub(super) cutoff_ms: Option<i64>,
}

impl AnalyticsWindow {
    /// Width in hours (`analyticsrange.Window.Hours`),
    /// derived from the cutoff instead of stored: bounded
    /// windows span `now - cutoff` rounded up to whole
    /// hours, clamped; unbounded is 0.
    pub(super) fn hours(&self, now_ms: i64) -> i64 {
        self.cutoff_ms.map_or(0, |cutoff_ms| {
            ((now_ms - cutoff_ms) / HOUR_MS + 1).min(MAX_WINDOW_HOURS)
        })
    }

    pub(super) fn label(&self, requested: &str) -> String {
        if self.cutoff_ms.is_none() {
            "all".to_string()
        } else {
            requested.to_string()
        }
    }
}

fn analytics_bounded(cutoff_ms: i64) -> AnalyticsWindow {
    let cutoff_ms = cutoff_ms.div_euclid(1000) * 1000;
    AnalyticsWindow {
        cutoff_ms: Some(cutoff_ms),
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
        "" | "24h" => return analytics_bounded(now_ms - 24 * HOUR_MS),
        "today" => return analytics_bounded(day_start_of(tz, now_ms)),
        "month" => {
            let (year, month, _) = local_civil(tz, now_ms);
            return analytics_bounded(tz.day_start_ms(year, month, 1));
        }
        "7d" => return analytics_bounded(now_ms - 7 * DAY_MS),
        "30d" => return analytics_bounded(now_ms - 30 * DAY_MS),
        "60d" => return analytics_bounded(now_ms - 60 * DAY_MS),
        "all" => {
            return AnalyticsWindow { cutoff_ms: None };
        }
        _ => {}
    }
    if let Some(n) = analytics_count(&raw, 'd') {
        return analytics_bounded(now_ms.saturating_sub(n.saturating_mul(DAY_MS)));
    }
    if let Some(n) = analytics_count(&raw, 'h') {
        return analytics_bounded(now_ms.saturating_sub(n.saturating_mul(HOUR_MS)));
    }
    analytics_bounded(now_ms - 24 * HOUR_MS)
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
