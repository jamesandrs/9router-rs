//! `CodeBuddy` billing-meter quota + `WorkBuddy` bare
//! no-usage message (JS `services/usage/codebuddy-cn.js`
//! both variants; Go usage dispatch for `WorkBuddy`).

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::auth::{bounded_json, fresh_token};
use super::{Spec, base_url, client_timeout, code_of, spec, text};
use crate::state::AppState;

fn num(precise: &Value, plain: &Value) -> f64 {
    precise
        .as_f64()
        .or_else(|| precise.as_str().and_then(|s| s.trim().parse().ok()))
        .or_else(|| plain.as_f64())
        .or_else(|| plain.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|f| f.is_finite())
        .unwrap_or(0.0)
}

/// Reset/expiry instant from a billing timestamp field:
/// RFC3339, `YYYY-MM-DD HH:MM:SS` (naive, read as UTC),
/// or epoch seconds/millis. Empty when unparseable.
fn reset_time(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        let s = s.trim();
        if s.is_empty() {
            return String::new();
        }
        if let Ok(n) = s.parse::<i64>() {
            return epoch_reset(n);
        }
        // "2026-09-30 23:59:59" -> RFC3339 UTC spelling.
        if s.len() == 19 && s.as_bytes()[10] == b' ' {
            return format!("{}T{}Z", &s[..10], &s[11..]);
        }
        return s.to_string();
    }
    v.as_i64().map_or_else(String::new, epoch_reset)
}

fn epoch_reset(n: i64) -> String {
    if n <= 0 {
        return String::new();
    }
    let ms = if n > 10_000_000_000 { n } else { n * 1000 };
    crate::keys::rfc3339_utc(ms)
}

fn cycle_end_ms(acc: &Value) -> Option<i64> {
    let reset = reset_time(&acc["CycleEndTime"]);
    parse_rfc3339_ms(&reset)
}

/// Minimal RFC3339 UTC parser for the billing fields
/// (`YYYY-MM-DDTHH:MM:SS(.fff)?Z`); offsets beyond `Z`
/// are not evidenced in either reference.
fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let bytes = s.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let field = |from: usize, to: usize| s[from..to].parse::<i64>().ok();
    let (year, month, day) = (field(0, 4)?, field(5, 7)?, field(8, 10)?);
    let (hour, min, sec) = (field(11, 13)?, field(14, 16)?, field(17, 19)?);
    // Days since epoch (Howard Hinnant's civil algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + hour) * 60 + min) * 60_000 + sec * 1000)
}

fn is_refill(acc: &Value) -> bool {
    let Some(cycle_end) = cycle_end_ms(acc) else {
        return false;
    };
    // Deduction end may arrive as epoch millis (number or
    // string) or a timestamp spelling; normalize to ms.
    let raw = &acc["DeductionEndTime"];
    let deduction = raw
        .as_i64()
        .or_else(|| raw.as_str().and_then(|s| s.trim().parse().ok()))
        .or_else(|| parse_rfc3339_ms(&reset_time(raw)));
    deduction.is_some_and(|end| end - cycle_end > 2 * 24 * 60 * 60 * 1000)
}

fn cadence(acc: &Value) -> &'static str {
    let start = parse_rfc3339_ms(&reset_time(&acc["CycleStartTime"]));
    let end = cycle_end_ms(acc);
    if let (Some(start), Some(end)) = (start, end) {
        let span_ms = end - start;
        if span_ms <= 129_600_000 {
            return "Daily";
        }
        if span_ms <= 864_000_000 {
            return "Weekly";
        }
    }
    "Monthly"
}

/// `CodeBuddy` billing-meter quota view (JS
/// `services/usage/codebuddy-cn.js`, both variants):
/// refill packs (cycle resets long before expiry) use
/// the `*Cycle*` balances and recur; bonus packs use
/// the lifetime balances and expire.
pub(crate) fn parse_quota(spec: &Spec, body: &Value) -> Value {
    if code_of(body) != 0 {
        let msg = text(body, &["msg", "message"]);
        return json!({"message": format!(
            "CodeBuddy CN quota error: {}",
            if msg.is_empty() { "unknown".into() } else { msg }
        )});
    }
    let accounts = body["data"]["Response"]["Data"]["Accounts"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if accounts.is_empty() {
        return json!({"message": "CodeBuddy CN connected. No credit package found."});
    }
    let mut refills: Vec<&Value> = accounts.iter().filter(|a| is_refill(a)).collect();
    let mut bonuses: Vec<&Value> = accounts.iter().filter(|a| !is_refill(a)).collect();
    let by_expiry = |a: &&Value, b: &&Value| {
        cycle_end_ms(a)
            .unwrap_or(i64::MAX)
            .cmp(&cycle_end_ms(b).unwrap_or(i64::MAX))
    };
    refills.sort_by(by_expiry);
    bonuses.sort_by(by_expiry);
    let mut quotas = json!({});
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for acc in &refills {
        let base = cadence(acc);
        let count = seen.entry(base).or_insert(0);
        *count += 1;
        let name = if *count > 1 {
            format!("{base} {count}")
        } else {
            base.to_string()
        };
        quotas[name] = json!({
            "used": num(&acc["CycleCapacityUsedPrecise"], &acc["CycleCapacityUsed"]),
            "total": num(&acc["CycleCapacitySizePrecise"], &acc["CycleCapacitySize"]),
            "resetAt": reset_time(&acc["CycleEndTime"]),
            "unlimited": false,
            "recurring": true,
        });
    }
    for (i, acc) in bonuses.iter().enumerate() {
        quotas[format!("Bonus Pack {}", i + 1)] = json!({
            "used": num(&acc["CapacityUsedPrecise"], &acc["CapacityUsed"]),
            "total": num(&acc["CapacitySizePrecise"], &acc["CapacitySize"]),
            "resetAt": reset_time(&acc["CycleEndTime"]),
            "unlimited": false,
            "recurring": false,
        });
    }
    let base_pkg = refills.first().copied().unwrap_or(&accounts[0]);
    let plan = text(base_pkg, &["PackageName", "SubProductName"]);
    let _ = spec;
    json!({
        "plan": if plan.is_empty() { "CodeBuddy".into() } else { plan },
        "quotas": quotas,
    })
}

/// Live quota for one connection (`GET /api/usage/{id}`):
/// `CodeBuddy` posts the billing meter on its own host;
/// `WorkBuddy` publishes no usage endpoint, so it answers
/// the bare named message (Go usage dispatch).
pub(crate) async fn usage_for(state: &AppState, id: &str) -> Result<Value, String> {
    let creds = crate::checkin::account_by_id(state, id).ok_or("connection not found")?;
    let spec = spec(&creds.provider).ok_or("unknown buddy provider")?;
    if spec.provider == "workbuddy" {
        return Ok(json!({
            "message": "WorkBuddy publishes no usage endpoint for third-party clients."
        }));
    }
    let token = fresh_token(state, &creds).await;
    if token.is_empty() {
        return Ok(json!({
            "message": format!("CodeBuddy ({}) credential not available.", spec.provider)
        }));
    }
    let url = format!("{}/v2/billing/meter/get-user-resource", base_url(&spec));
    let (ua, ide) = if spec.provider == "codebuddy-intl" {
        ("IDE/2.108.1 CodeBuddy/2.108.1", "IDE")
    } else {
        ("CLI/2.133.1 CodeBuddy/2.133.1", "CLI")
    };
    let resp = client_timeout(20)?
        .post(&url)
        .header("authorization", format!("Bearer {token}"))
        .header("user-agent", ua)
        .header("x-product", "SaaS")
        .header("x-ide-type", ide)
        .header("x-ide-name", ide)
        .header("x-requested-with", "XMLHttpRequest")
        .header("x-codebuddy-request", "1")
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .body("{}")
        .send()
        .await;
    let resp = match resp {
        Ok(resp) => resp,
        Err(e) => {
            return Ok(json!({
                "message": format!("CodeBuddy ({}) error: {e}", spec.provider)
            }));
        }
    };
    let (status, data) = bounded_json(resp).await?;
    if matches!(status, 401 | 403) {
        return Ok(json!({"message": "CodeBuddy CN credential invalid or expired."}));
    }
    if !(200..300).contains(&status) {
        return Ok(json!({"message": format!("CodeBuddy CN quota API error ({status}).")}));
    }
    if !data.is_object() {
        return Ok(json!({
            "message": format!("CodeBuddy ({}) error: invalid JSON", spec.provider)
        }));
    }
    Ok(parse_quota(&spec, &data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codebuddy_quota_parse_refill_and_bonus() {
        let cn = spec("codebuddy-cn").expect("cn");
        // Cycle end 2026-10-01, deduction end far later = refill.
        let cycle_end_ms = parse_rfc3339_ms("2026-10-01T00:00:00Z").expect("ms");
        let view = parse_quota(
            &cn,
            &json!({"code":0,"data":{"Response":{"Data":{"Accounts":[
                {"PackageName":"Pro","CycleStartTime":"2026-09-01 00:00:00",
                 "CycleEndTime":"2026-10-01 00:00:00",
                 "DeductionEndTime": cycle_end_ms + 90 * 86_400_000_i64,
                 "CycleCapacityUsedPrecise":"6.54","CycleCapacityUsed":6.5,
                 "CycleCapacitySizePrecise":"500","CycleCapacitySize":500},
                {"CycleStartTime":"2026-09-01 00:00:00",
                 "CycleEndTime":"2026-10-01 00:00:00",
                 "DeductionEndTime": cycle_end_ms,
                 "CapacityUsed":10,"CapacitySize":100}
            ]}}}}),
        );
        assert_eq!(view["plan"], "Pro");
        assert_eq!(view["quotas"]["Monthly"]["used"], 6.54);
        assert_eq!(view["quotas"]["Monthly"]["total"], 500.0);
        assert_eq!(view["quotas"]["Monthly"]["recurring"], true);
        assert_eq!(view["quotas"]["Monthly"]["resetAt"], "2026-10-01T00:00:00Z");
        assert_eq!(view["quotas"]["Bonus Pack 1"]["used"], 10.0);
        assert_eq!(view["quotas"]["Bonus Pack 1"]["recurring"], false);
        let empty = parse_quota(&cn, &json!({"code":0,"data":{"Response":{"Data":{}}}}));
        assert!(
            empty["message"]
                .as_str()
                .is_some_and(|m| m.contains("No credit"))
        );
        let err = parse_quota(&cn, &json!({"code":7,"msg":"bad"}));
        assert!(err["message"].as_str().is_some_and(|m| m.contains("bad")));
    }
}
