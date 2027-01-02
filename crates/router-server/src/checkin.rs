//! Qoder + `MiniMax` Code daily check-in, ported from
//! 9router-go `internal/qodercheckin` + `internal/minimaxcheckin`
//! plus dashboard signed `MiniMax` account client (magpie contract).
//! Accounts correlate to stored `OAuth` connections by id;
//! sites never share credentials or hosts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Value, json};

use crate::providers::oauth::OAuthCredentials;
use crate::state::AppState;

pub(crate) const QODER_PROVIDERS: [&str; 3] = ["qoder", "qoder-cn", "qoder-team"];
pub(crate) const MINIMAX_PROVIDERS: [&str; 2] = ["minimax-code", "minimax-code-global"];

fn now_rfc3339() -> String {
    crate::keys::rfc3339_utc(crate::now_ms())
}

fn result(
    outcome: &str,
    provider: &str,
    account: &str,
    id: &str,
    credit: f64,
    streak: i64,
    message: &str,
) -> Value {
    let mut v = json!({"outcome": outcome, "credit": credit, "streak": streak,
        "provider": provider, "account": account, "accountId": id,
        "checkedAt": now_rfc3339()});
    if !message.is_empty() {
        v["message"] = json!(message);
    }
    v
}

// --- ledger (JSON file under data_dir, atomic 0600) ---

fn ledger_path(data_dir: &Path, kind: &str) -> PathBuf {
    data_dir.join(format!("{kind}-checkin.json"))
}

pub(crate) fn ledger_read(data_dir: &Path, kind: &str) -> BTreeMap<String, Value> {
    std::fs::read(ledger_path(data_dir, kind))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn ledger_record(data_dir: &Path, kind: &str, entry: &Value) {
    let mut map = ledger_read(data_dir, kind);
    let key = format!(
        "{}\0{}",
        entry["provider"].as_str().unwrap_or_default(),
        entry["accountId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| entry["account"].as_str().unwrap_or_default())
    );
    map.insert(key, entry.clone());
    let Ok(bytes) = serde_json::to_vec_pretty(&map) else {
        return;
    };
    let path = ledger_path(data_dir, kind);
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub(crate) fn ledger_view(data_dir: &Path, kind: &str) -> Value {
    let mut by_account = serde_json::Map::new();
    for entry in ledger_read(data_dir, kind).into_values() {
        let key = entry["accountId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| entry["account"].as_str().unwrap_or_default())
            .to_string();
        by_account.insert(key, entry);
    }
    json!({"checkins": by_account})
}

// --- accounts correlation ---

pub(crate) fn active_accounts(state: &AppState, providers: &[&str]) -> Vec<OAuthCredentials> {
    let mut out = Vec::new();
    let Ok(guard) = state.providers.lock() else {
        return out;
    };
    let Some(store) = guard.as_ref() else {
        return out;
    };
    for provider in providers {
        for id in store.oauth_active_ids(provider).unwrap_or_default() {
            if let Ok(Some(creds)) = store.oauth_credentials(&id)
                && creds.active
            {
                out.push(creds);
            }
        }
    }
    out
}

pub(crate) fn account_by_id(state: &AppState, id: &str) -> Option<OAuthCredentials> {
    let guard = state.providers.lock().ok()?;
    guard.as_ref()?.oauth_credentials(id).ok()?
}

fn account_name(creds: &OAuthCredentials) -> String {
    if creds.email.is_empty() {
        creds.id.clone()
    } else {
        creds.email.clone()
    }
}

pub(crate) fn data_field(data: &str, keys: &[&str]) -> String {
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return String::new();
    };
    // Ids may be stored as JSON numbers, not only strings.
    let scalar = |value: Option<&Value>| -> Option<String> {
        match value {
            Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        }
    };
    for key in keys {
        if let Some(s) = scalar(v.get(key)) {
            return s;
        }
        if let Some(s) = scalar(v.get("providerSpecificData").and_then(|p| p.get(key))) {
            return s;
        }
    }
    String::new()
}

pub(crate) fn client() -> Result<wreq::Client, String> {
    wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())
}

/// Append one chunk under `cap`: an over-cap chunk is
/// rejected whole, never buffered first.
pub(crate) fn capped_push(buf: &mut Vec<u8>, chunk: &[u8], cap: usize) -> Result<(), String> {
    if buf
        .len()
        .checked_add(chunk.len())
        .is_none_or(|total| total > cap)
    {
        return Err("reply too large".into());
    }
    buf.extend_from_slice(chunk);
    Ok(())
}

/// JSON reply read under a hard 1 `MiB` stream cap (see
/// [`bounded_json_capped`]).
pub(crate) async fn bounded_json(resp: wreq::Response) -> Result<(u16, Value), String> {
    bounded_json_capped(resp, 1 << 20).await
}

/// JSON reply read under a hard `cap`-byte stream cap:
/// the body is consumed chunk by chunk and aborted the
/// moment it exceeds the cap, never buffered whole
/// before the check. Callers with a legitimately larger
/// catalogue (`WorkBuddy` `/v3/config`) pass their own
/// cap instead of reading the body unbounded.
pub(crate) async fn bounded_json_capped(
    resp: wreq::Response,
    cap: usize,
) -> Result<(u16, Value), String> {
    use futures_core::Stream as _;
    let status = resp.status().as_u16();
    let mut stream = crate::forward::stream::wreq_chunk_stream(resp);
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) =
        std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx)).await
    {
        capped_push(&mut bytes, &chunk?, cap)?;
    }
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

// --- Qoder ---

fn qoder_base(provider: &str) -> Option<&'static str> {
    match provider {
        "qoder" => Some("https://openapi.qoder.sh/sash/api/v1/me/campaigns"),
        "qoder-cn" | "qoder-team" => Some("https://openapi.qoder.com.cn/sash/api/v1/me/campaigns"),
        _ => None,
    }
}

async fn qoder_call(token: &str, method: wreq::Method, url: &str) -> Result<Value, String> {
    let mut req = client()?
        .request(method.clone(), url)
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {}", token.trim()));
    if method == wreq::Method::POST {
        req = req.body("{}");
    }
    let (status, body) = bounded_json(req.send().await.map_err(|e| e.to_string())?).await?;
    if status == 401 || status == 403 {
        return Err("qoder sign-in has expired — sign in again".into());
    }
    if !(200..300).contains(&status) {
        let msg = body["error"]["message"]
            .as_str()
            .or_else(|| body["message"].as_str())
            .unwrap_or_default();
        return Err(if msg.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {msg}")
        });
    }
    Ok(body)
}

fn qoder_when(v: f64) -> i64 {
    let secs = if v > 1e12 { v / 1000.0 } else { v };
    format!("{secs:.0}").parse().unwrap_or(i64::MAX)
}

/// Pure campaign evaluation (Go `Checker.Check` core).
pub(crate) fn evaluate_qoder(list: &Value, now_s: i64) -> (String, f64, Vec<String>, String) {
    let daily: Vec<&Value> = list["campaigns"].as_array().map_or_default(|a| {
        a.iter()
            .filter(|c| c["actionType"] == "CLAIM_BENEFIT")
            .collect()
    });
    if daily.is_empty() {
        return ("inactive".into(), 0.0, vec![], String::new());
    }
    let claimable: Vec<String> = daily
        .iter()
        .filter(|c| c["claimStatus"] == "CLAIMABLE")
        .filter_map(|c| c["campaignId"].as_str().map(str::to_string))
        .filter(|s| !s.is_empty())
        .collect();
    if !claimable.is_empty() {
        return ("claim".into(), 0.0, claimable, String::new());
    }
    for c in &daily {
        let active = now_s >= qoder_when(c["startAt"].as_f64().unwrap_or(0.0))
            && now_s < qoder_when(c["endAt"].as_f64().unwrap_or(0.0));
        if c["claimStatus"] == "CLAIMED" && active {
            return (
                "done".into(),
                c["benefit"]["amount"].as_f64().unwrap_or(0.0),
                vec![],
                String::new(),
            );
        }
    }
    (
        "failed".into(),
        0.0,
        vec![],
        "today's credits aren't offered yet".into(),
    )
}

pub(crate) async fn check_qoder(state: &AppState, creds: &OAuthCredentials) -> Value {
    let name = account_name(creds);
    let entry = check_qoder_inner(creds, &name).await;
    ledger_record(&state.data_dir, "qoder", &entry);
    entry
}

async fn check_qoder_inner(creds: &OAuthCredentials, name: &str) -> Value {
    let failed = |m: &str| result("failed", &creds.provider, name, &creds.id, 0.0, 0, m);
    let Some(base) = qoder_base(&creds.provider) else {
        return failed("unknown Qoder site");
    };
    // Token correlation: access slot, else sealed data job/api token (PAT).
    let token = if creds.access.trim().is_empty() {
        data_field(
            &creds.data,
            &["accessToken", "deviceToken", "jobToken", "apiKey"],
        )
    } else {
        creds.access.clone()
    };
    if token.trim().is_empty() || creds.id.is_empty() {
        return failed("missing token or account id");
    }
    let list = match qoder_call(&token, wreq::Method::GET, base).await {
        Ok(v) => v,
        Err(e) => return failed(&e),
    };
    let (outcome, credit, claimable, message) = evaluate_qoder(&list, crate::now_ms() / 1000);
    if outcome != "claim" {
        return result(
            &outcome,
            &creds.provider,
            name,
            &creds.id,
            credit,
            0,
            &message,
        );
    }
    let mut credit = 0.0;
    let mut claimed = 0;
    let mut why = String::new();
    for id in &claimable {
        let url = format!("{base}/{}/claim", url_escape(id));
        match qoder_call(&token, wreq::Method::POST, &url).await {
            Ok(mut got) => {
                if got["data"].is_object() {
                    got = got["data"].clone();
                }
                if got["status"] == "CLAIMED" {
                    claimed += 1;
                    credit += got["benefit"]["amount"].as_f64().unwrap_or(0.0);
                } else {
                    why = format!("the claim answered {:?}", got["status"]);
                }
            }
            Err(e) => why = e,
        }
    }
    if claimed == 0 {
        return failed(&why);
    }
    result("claimed", &creds.provider, name, &creds.id, credit, 0, "")
}

fn url_escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// --- MiniMax Code signed account API ---

pub(crate) struct MiniMaxSite {
    pub id: &'static str,
    pub account: &'static str,
    pub agent: &'static str,
    pub agent_fallback: Option<&'static str>,
    /// Platform host for the plain-Bearer `coding_plan/remains`
    /// M Plan windows read (Go `miniMaxCodeSites.platform`).
    pub platform: &'static str,
    pub chat: &'static str,
    pub lang: &'static str,
}

pub(crate) fn minimax_site(provider: &str) -> Option<MiniMaxSite> {
    match provider {
        "minimax-code" => Some(MiniMaxSite {
            id: "minimax-code",
            account: "https://account.minimax.cn",
            agent: "https://agent.minimaxi.com",
            agent_fallback: Some("https://agent.minimax.cn"),
            platform: "https://www.minimaxi.com",
            chat: "https://agent.minimax.cn/mavis/api/v1/llm/v1/messages",
            lang: "zh",
        }),
        "minimax-code-global" => Some(MiniMaxSite {
            id: "minimax-code-global",
            account: "https://account.minimax.io",
            agent: "https://agent.minimax.io",
            agent_fallback: None,
            platform: "https://platform.minimax.io",
            chat: "https://agent.minimax.io/mavis/api/v1/llm/v1/messages",
            lang: "en",
        }),
        _ => None,
    }
}

pub(crate) const MINIMAX_MODELS: [(&str, u64, u64, bool); 4] = [
    ("MiniMax-M3.1-Flash-Preview", 512_000, 128_000, true),
    ("MiniMax-M3", 512_000, 128_000, true),
    ("MiniMax-M2.7", 200_000, 128_000, false),
    ("MiniMax-M2.7-highspeed", 200_000, 128_000, false),
];

const S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];
const K: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];
pub(crate) fn md5_hex(data: &[u8]) -> String {
    // RFC 1321, small self-contained (signing only).
    let mut msg = data.to_vec();
    let bitlen = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_le_bytes());
    let (mut aa, mut bb, mut cc, mut dd) = (
        0x6745_2301_u32,
        0xefcd_ab89_u32,
        0x98ba_dcfe_u32,
        0x1032_5476_u32,
    );
    for chunk in msg.as_chunks::<64>().0 {
        let words: Vec<u32> = chunk
            .as_chunks::<4>()
            .0
            .iter()
            .map(|vc| u32::from_le_bytes([vc[0], vc[1], vc[2], vc[3]]))
            .collect();
        let (mut va, mut vb, mut vc, mut vd) = (aa, bb, cc, dd);
        for i in 0..64 {
            let (func, idx) = match i / 16 {
                0 => ((vb & vc) | (!vb & vd), i),
                1 => ((vd & vb) | (!vd & vc), (5 * i + 1) % 16),
                2 => (vb ^ vc ^ vd, (3 * i + 5) % 16),
                _ => (vc ^ (vb | !vd), (7 * i) % 16),
            };
            let tmp = vd;
            vd = vc;
            vc = vb;
            vb = vb.wrapping_add(
                va.wrapping_add(func)
                    .wrapping_add(K[i])
                    .wrapping_add(words[idx])
                    .rotate_left(S[i]),
            );
            va = tmp;
        }
        aa = aa.wrapping_add(va);
        bb = bb.wrapping_add(vb);
        cc = cc.wrapping_add(vc);
        dd = dd.wrapping_add(vd);
    }
    [aa, bb, cc, dd]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .fold(String::new(), |mut acc, vb| {
            use std::fmt::Write as _;
            let _ = write!(acc, "{vb:02x}");
            acc
        })
}

fn encode_uri_component(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn form_escape(s: &str) -> String {
    // Go url.Values.Encode escaping.
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Integer field that may arrive as float or numeric string
/// (Go `usageNum` parity); `as_i64` alone rejects `2.0`.
fn num_i64(v: &Value) -> Option<i64> {
    let f = v
        .as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|f| f.is_finite() && f.fract() == 0.0)?;
    (f.abs() < 9.0e15)
        .then(|| format!("{f:.0}").parse().ok())
        .flatten()
}

fn num_f64(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|f| f.is_finite())
        .unwrap_or(0.0)
}

/// IANA zone name for the check-in `timezone_id` parameter:
/// the sign-in panel rejects a missing/offset value with
/// `invalid timezone_id`, so the desktop identity query alone
/// always failed. Resolve `TZ`, `/etc/localtime`, Android's
/// `persist.sys.timezone` (Termux), then an offset-exact
/// `Etc/GMT` name.
fn local_timezone_id() -> String {
    fn valid(name: &str) -> Option<String> {
        let name = name.trim().trim_start_matches(':');
        let name = name
            .rsplit("zoneinfo/")
            .next()
            .unwrap_or(name)
            .trim_matches('/');
        (name.contains('/')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/_+-.".contains(c)))
        .then(|| name.to_string())
    }
    if let Ok(tz) = std::env::var("TZ")
        && let Some(name) = valid(&tz)
    {
        return name;
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime")
        && let Some(name) = valid(&target.to_string_lossy())
    {
        return name;
    }
    if let Ok(out) = std::process::Command::new("getprop")
        .arg("persist.sys.timezone")
        .output()
        && let Some(name) = valid(&String::from_utf8_lossy(&out.stdout))
    {
        return name;
    }
    // Offset-exact fallback; sign inverts per Etc/GMT naming.
    let offset = -tz_offset_negated();
    match offset {
        0 => "Etc/UTC".to_string(),
        s if s % 3600 == 0 => format!("Etc/GMT{:+}", -s / 3600),
        // Sub-hour offsets have no Etc/GMT name; nearest named
        // zone with the same day boundary for common offsets.
        19_800 => "Asia/Kolkata".to_string(),
        20_700 => "Asia/Kathmandu".to_string(),
        23_400 => "Asia/Yangon".to_string(),
        12_600 => "Asia/Tehran".to_string(),
        16_200 => "Asia/Kabul".to_string(),
        _ => "Etc/UTC".to_string(),
    }
}

fn tz_offset_negated() -> i64 {
    // Local offset east-positive seconds, negated (Go convention).
    let out = std::process::Command::new("date")
        .arg("+%z")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    let s = out.trim();
    if s.len() == 5 {
        let sign = if s.starts_with('-') { -1 } else { 1 };
        let h: i64 = s[1..3].parse().unwrap_or(0);
        let m: i64 = s[3..5].parse().unwrap_or(0);
        return -sign * (h * 3600 + m * 60);
    }
    0
}

/// Business-envelope refusal inside a reply: `(code, message)`
/// from `statusInfo` or `base_resp`, whichever fired.
fn minimax_envelope_error(env: &Value) -> Option<(i64, String)> {
    let code = num_i64(&env["statusInfo"]["code"]).unwrap_or(0);
    if code != 0 {
        let msg = env["statusInfo"]["message"]
            .as_str()
            .or_else(|| env["statusInfo"]["msg"].as_str())
            .filter(|m| !m.trim().is_empty())
            .map_or_else(|| format!("status {code}"), str::to_string);
        return Some((code, msg));
    }
    let base_code = num_i64(&env["base_resp"]["status_code"]).unwrap_or(0);
    if base_code != 0 {
        let msg = env["base_resp"]["status_msg"]
            .as_str()
            .filter(|m| !m.trim().is_empty())
            .map_or_else(|| format!("status {base_code}"), str::to_string);
        return Some((base_code, msg));
    }
    // Top-level code/message shape some refusals use.
    let top = num_i64(&env["code"])
        .or_else(|| num_i64(&env["error_code"]))
        .unwrap_or(0);
    if top != 0 {
        let msg = env["message"]
            .as_str()
            .or_else(|| env["msg"].as_str())
            .filter(|m| !m.trim().is_empty())
            .map_or_else(|| format!("status {top}"), str::to_string);
        return Some((top, msg));
    }
    None
}

/// Global check-in ineligibility codes (magpie): explicit
/// per-account unavailability, and subscribers-only refusal.
/// Neither is a transient failure; neither retries.
const GLOBAL_CHECKIN_UNAVAILABLE_CODE: i64 = 1_406_010_471;
const GLOBAL_CHECKIN_PAID_CODE: i64 = 1_406_011_050;

fn minimax_checkin_ineligible(site: &MiniMaxSite, msg: &str) -> Option<&'static str> {
    if site.id != "minimax-code-global" {
        return None;
    }
    if msg.contains(&GLOBAL_CHECKIN_UNAVAILABLE_CODE.to_string()) {
        Some(
            "Daily check-in Credits are currently unavailable for this account              (code 1406010471)",
        )
    } else {
        None
    }
}

/// Signed `MiniMax` account call. Err((status,msg)); status 401 distinct.
pub(crate) async fn minimax_signed_call(
    site: &MiniMaxSite,
    path: &str,
    token: &str,
    user_id: &str,
    body: Option<&Value>,
    extra_query: &[(&str, &str)],
) -> Result<Value, (u16, String)> {
    match minimax_signed_once(site.agent, site, path, token, user_id, body, extra_query).await {
        Err((0, msg)) => match site.agent_fallback {
            Some(fallback) => {
                minimax_signed_once(fallback, site, path, token, user_id, body, extra_query)
                    .await
                    .map_err(|e| if e.0 == 0 { (0, msg) } else { e })
            }
            None => Err((0, msg)),
        },
        other => other,
    }
}

async fn minimax_signed_once(
    host: &str,
    site: &MiniMaxSite,
    path: &str,
    token: &str,
    user_id: &str,
    body: Option<&Value>,
    extra_query: &[(&str, &str)],
) -> Result<Value, (u16, String)> {
    let now_ms = crate::now_ms();
    let mut query: BTreeMap<&str, String> = BTreeMap::from([
        ("device_platform", "mcode".into()),
        ("biz_id", "3".into()),
        ("app_id", "3001".into()),
        ("version_code", "22201".into()),
        ("unix", now_ms.to_string()),
        ("timezone_offset", tz_offset_negated().to_string()),
        ("sys_language", site.lang.into()),
        ("lang", site.lang.into()),
        ("device_id", "0".into()),
        ("os_name", std::env::consts::OS.into()),
        ("browser_name", "mcode".into()),
        (
            "user_id",
            if user_id.is_empty() {
                "0".into()
            } else {
                user_id.into()
            },
        ),
        ("client", "mcode".into()),
    ]);
    for (k, v) in extra_query {
        query.insert(k, (*v).to_string());
    }
    let query_str = query
        .iter()
        .map(|(k, v)| format!("{}={}", form_escape(k), form_escape(v)))
        .collect::<Vec<_>>()
        .join("&");
    let body_json = body.map_or_default(std::string::ToString::to_string);
    let at = format!("{path}?{query_str}");
    let signed = format!(
        "{}_{}{}{}",
        encode_uri_component(&at),
        body_json,
        md5_hex(now_ms.to_string().as_bytes()),
        "ooui"
    );
    let yy = md5_hex(signed.as_bytes());
    let ts = (now_ms / 1000).to_string();
    let signature = md5_hex(format!("{ts}I*7Cf%WZ#S&%1RlZJ&C2{body_json}").as_bytes());
    let client = client().map_err(|e| (0, e))?;
    let mut req = if body.is_some() {
        client.post(format!("{host}{at}")).body(body_json)
    } else {
        client.get(format!("{host}{at}"))
    };
    req = req
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .header("user-agent", "MiniMaxCode")
        .header("authorization", format!("Bearer {}", token.trim()))
        .header("yy", yy)
        .header("x-timestamp", ts)
        .header("x-signature", signature);
    let resp = req.send().await.map_err(|e| (0, e.to_string()))?;
    let (status, env) = bounded_json(resp).await.map_err(|e| (0, e))?;
    if status == 401 || status == 403 {
        return Err((status, "MiniMax Code sign-in expired — unauthorized".into()));
    }
    // Preserve the envelope code + message on every refusal
    // (magpie `checked`/`replyCodes`): discarding them turned
    // explicit ineligibility (1406010471) into a bare failure
    // and the paid-plan 500 (1406011050) into "HTTP 500".
    if let Some((code, msg)) = minimax_envelope_error(&env) {
        let status = if code == 1_000_048 {
            401
        } else if status != 200 {
            status
        } else {
            400
        };
        return Err((status, format!("{msg} (code {code})")));
    }
    if status != 200 {
        return Err((status, format!("HTTP {status}")));
    }
    Ok(env)
}

pub(crate) async fn minimax_identity(
    site: &MiniMaxSite,
    token: &str,
) -> Result<String, (u16, String)> {
    let env = minimax_signed_call(site, "/v1/api/user/info", token, "", None, &[]).await?;
    let info = env["data"]["userInfo"]
        .clone()
        .if_object()
        .or_else(|| env["data"]["user_info"].clone().if_object())
        .or_else(|| env["data"].clone().if_object())
        .unwrap_or(Value::Null);
    for key in ["realUserID", "real_user_id", "userID", "user_id", "id"] {
        match &info[key] {
            Value::String(s) if !s.trim().is_empty() => return Ok(s.trim().to_string()),
            Value::Number(n) => return Ok(n.to_string()),
            _ => {}
        }
    }
    Err((400, "MiniMax user info: no realUserID".into()))
}

trait IfObject {
    fn if_object(self) -> Option<Value>;
}
impl IfObject for Value {
    fn if_object(self) -> Option<Value> {
        self.is_object().then_some(self)
    }
}

/// Pure panel evaluation: (outcome, credit, streak, `need_claim`).
pub(crate) fn evaluate_minimax_panel(env: &Value) -> Result<(String, f64, i64, bool), String> {
    let mut days: Vec<Value> = env["data"]["days"].as_array().cloned().unwrap_or_default();
    if days.is_empty() {
        return Err("check-in status: no panel in the reply".into());
    }
    days.sort_by_key(|d| num_i64(&d["day_no"]).unwrap_or(0));
    if days.len() != 7
        || days
            .iter()
            .enumerate()
            .any(|(i, d)| num_i64(&d["day_no"]) != Some(i64::try_from(i).unwrap_or(i64::MAX) + 1))
        || days.iter().filter(|d| d["is_today"] == true).count() > 1
        || days
            .iter()
            .filter(|d| num_i64(&d["status"]) == Some(2))
            .count()
            > 1
    {
        return Err("check-in status: malformed panel".into());
    }
    let Some(today) = days.iter().position(|d| d["is_today"] == true) else {
        return Ok(("inactive".into(), 0.0, 0, false));
    };
    let streak_from = |end: i64| -> i64 {
        let mut n = 0;
        let mut j = end;
        while j >= 0
            && num_i64(&days[usize::try_from(j).unwrap_or(usize::MAX)]["status"]) == Some(3)
        {
            n += 1;
            j -= 1;
        }
        n
    };
    let points = num_f64(&days[today]["points"]).max(0.0);
    match num_i64(&days[today]["status"]) {
        Some(3) => Ok((
            "done".into(),
            points,
            streak_from(i64::try_from(today).unwrap_or(i64::MAX)),
            false,
        )),
        Some(2) => Ok((
            String::new(),
            0.0,
            streak_from(i64::try_from(today).unwrap_or(i64::MAX) - 1),
            true,
        )),
        Some(4) => Ok(("ineligible".into(), 0.0, 0, false)),
        _ => Ok(("inactive".into(), 0.0, 0, false)),
    }
}

pub(crate) fn evaluate_minimax_claim(
    env: &Value,
    streak_before: i64,
) -> Result<(String, f64, i64), String> {
    let credit = num_f64(&env["data"]["points"]).max(0.0);
    match num_i64(&env["data"]["claim_result"]) {
        Some(1) => Ok(("claimed".into(), credit, streak_before + 1)),
        Some(2) => Ok(("done".into(), credit, streak_before + 1)),
        other => Err(format!("check-in claim: unknown claim_result {other:?}")),
    }
}

/// Desktop identity plus the IANA `timezone_id` the panel
/// requires (missing/offset values answer
/// `invalid timezone_id`).
fn checkin_query() -> Vec<(&'static str, String)> {
    vec![
        ("device_platform", "web".to_string()),
        ("is_desktop", "1".to_string()),
        ("desktop_version", "0.6.12".to_string()),
        ("timezone_id", local_timezone_id()),
    ]
}

/// Whether the account holds an active paid plan, per
/// `coding_plan/remains` (magpie `hasPaidPlan`): active
/// model rows = yes, 2062 = no, anything else = unknown.
async fn minimax_has_paid_plan(site: &MiniMaxSite, token: &str) -> Option<bool> {
    let resp = client()
        .ok()?
        .get(format!(
            "{}/v1/api/openplatform/coding_plan/remains",
            site.platform
        ))
        .header("accept", "application/json")
        .header("authorization", format!("Bearer {}", token.trim()))
        .send()
        .await
        .ok()?;
    let (status, body) = bounded_json(resp).await.ok()?;
    if status != 200 {
        return None;
    }
    let code = num_i64(&body["base_resp"]["status_code"]).unwrap_or(0);
    if code == 2062 {
        return Some(false);
    }
    if code == 0
        && body["model_remains"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    {
        return Some(true);
    }
    None
}

async fn minimax_attempt(
    site: &MiniMaxSite,
    token: &str,
    user_id: &str,
) -> Result<(String, f64, i64, String), (u16, String)> {
    let user_id = if user_id.trim().is_empty() {
        minimax_identity(site, token).await?
    } else {
        user_id.to_string()
    };
    // 5xx retry x10, backoff 500ms doubling cap 3s (Go retry
    // layer) — except the known ineligibility codes, which
    // answer the same every time.
    let query = checkin_query();
    let call_retry = |path: &'static str, body: Option<Value>| {
        let user_id = user_id.clone();
        let token = token.to_string();
        let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
        async move {
            let mut delay = 500u64;
            let mut last = (0u16, String::new());
            for attempt in 0..10 {
                match minimax_signed_call(site, path, &token, &user_id, body.as_ref(), &query).await
                {
                    Ok(v) => return Ok(v),
                    Err(e)
                        if e.0 >= 500
                            && attempt < 9
                            && !e.1.contains(&GLOBAL_CHECKIN_PAID_CODE.to_string())
                            && !e.1.contains(&GLOBAL_CHECKIN_UNAVAILABLE_CODE.to_string()) =>
                    {
                        last = e;
                        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                        delay = (delay * 2).min(3000);
                    }
                    Err(e) => return Err(e),
                }
            }
            Err(last)
        }
    };
    let env = match call_retry("/minimax-cloud/api/v1/signin/status", None).await {
        Ok(env) => env,
        Err((status, msg)) => {
            // Explicit per-account ineligibility is an outcome,
            // not a failure (magpie): the card said "failed"
            // for an account MiniMax simply won't pay.
            if let Some(message) = minimax_checkin_ineligible(site, &msg) {
                return Ok(("ineligible".into(), 0.0, 0, message.to_string()));
            }
            if site.id == "minimax-code-global"
                && status == 500
                && msg.contains(&GLOBAL_CHECKIN_PAID_CODE.to_string())
                && minimax_has_paid_plan(site, token).await != Some(true)
            {
                return Ok((
                    "ineligible".into(),
                    0.0,
                    0,
                    "MiniMax Code (Global) daily check-in requires an active paid plan \
                     (code 1406011050)"
                        .to_string(),
                ));
            }
            return Err((status, msg));
        }
    };
    let (outcome, credit, streak, need_claim) =
        evaluate_minimax_panel(&env).map_err(|e| (400, e))?;
    if !need_claim {
        return Ok((outcome, credit, streak, String::new()));
    }
    let claim = call_retry("/minimax-cloud/api/v1/signin/claim", Some(json!({}))).await?;
    let (outcome, credit, streak) = evaluate_minimax_claim(&claim, streak).map_err(|e| (400, e))?;
    Ok((outcome, credit, streak, String::new()))
}

/// Spent-refresh cache: refresh grants are single-use, so a
/// concurrent caller holding the same spent token must get the
/// already-rotated access token, never re-present the grant
/// (Go singleflight + 10s cache keyed by spent token).
fn minimax_refresh_cache() -> &'static Mutex<BTreeMap<String, (String, i64)>> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, (String, i64)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn minimax_refresh_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn minimax_refresh_cached(spent: &str) -> Option<String> {
    let mut map = minimax_refresh_cache().lock().ok()?;
    let now = crate::now_ms();
    map.retain(|_, (_, until)| *until > now);
    map.get(spent).map(|(access, _)| access.clone())
}

/// Refresh `MiniMax` token (single-use rotation persisted).
pub(crate) async fn minimax_refresh(
    state: &AppState,
    creds: &OAuthCredentials,
) -> Result<String, String> {
    let site = minimax_site(&creds.provider).ok_or("unknown MiniMax Code site")?;
    if creds.refresh.trim().is_empty() {
        return Err("no refresh token".into());
    }
    if let Some(access) = minimax_refresh_cached(creds.refresh.trim()) {
        return Ok(access);
    }
    // Serialize refreshes; re-check cache after acquiring so a
    // queued caller with the same spent grant reuses the result.
    let _guard = minimax_refresh_lock().lock().await;
    if let Some(access) = minimax_refresh_cached(creds.refresh.trim()) {
        return Ok(access);
    }
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", creds.refresh.trim()),
        ("client_id", "mcode-public"),
        ("scope", "agent.default"),
        ("audience", "agent-backend"),
    ]
    .iter()
    .map(|(k, v)| format!("{}={}", form_escape(k), form_escape(v)))
    .collect::<Vec<_>>()
    .join("&");
    let resp = client()?
        .post(format!("{}/oauth2/token", site.account))
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let (status, body) = bounded_json(resp).await?;
    let access = body["access_token"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if status != 200 || access.is_empty() {
        return Err(format!(
            "MiniMax refresh HTTP {status}: {}",
            body["error"].as_str().unwrap_or_default()
        ));
    }
    let refresh = body["refresh_token"].as_str().unwrap_or_default();
    let expires_in = body["expires_in"]
        .as_i64()
        .filter(|n| *n > 0)
        .unwrap_or(3600);
    if let Ok(mut guard) = state.providers.lock()
        && let Some(store) = guard.as_mut()
    {
        let _ = store.oauth_update_tokens(
            &creds.id,
            &access,
            refresh,
            crate::now_ms() + expires_in * 1000,
            crate::now_ms(),
        );
    }
    if let Ok(mut map) = minimax_refresh_cache().lock() {
        map.insert(
            creds.refresh.trim().to_string(),
            (access.clone(), crate::now_ms() + 10_000),
        );
    }
    Ok(access)
}

pub(crate) async fn check_minimax(state: &AppState, creds: &OAuthCredentials) -> Value {
    let name = account_name(creds);
    let entry = check_minimax_inner(state, creds, &name).await;
    ledger_record(&state.data_dir, "minimax", &entry);
    entry
}

async fn check_minimax_inner(state: &AppState, creds: &OAuthCredentials, name: &str) -> Value {
    let failed = |m: &str| result("failed", &creds.provider, name, &creds.id, 0.0, 0, m);
    let Some(site) = minimax_site(&creds.provider) else {
        return failed("unknown MiniMax Code site");
    };
    if creds.access.trim().is_empty() {
        return failed("not signed in");
    }
    let user_id = data_field(&creds.data, &["realUserID", "real_user_id"]);
    let mut outcome = minimax_attempt(&site, &creds.access, &user_id).await;
    if let Err((401, _)) = outcome {
        // Renew once, re-resolve user id, redo (403 never renews).
        match minimax_refresh(state, creds).await {
            Ok(new_token) => outcome = minimax_attempt(&site, &new_token, "").await,
            Err(e) => outcome = Err((401, e)),
        }
    }
    match outcome {
        Ok((outcome, credit, streak, message)) => result(
            &outcome,
            &creds.provider,
            name,
            &creds.id,
            credit,
            streak,
            &message,
        ),
        Err((_, msg)) => failed(&msg),
    }
}

// --- loops ---

fn toggle(state: &AppState, key: &str) -> bool {
    crate::fresh_raw(state)
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub(crate) async fn run_loops(state: Arc<AppState>) {
    loop {
        if toggle(&state, "qoderCheckin") {
            for creds in active_accounts(&state, &QODER_PROVIDERS) {
                let entry = check_qoder(&state, &creds).await;
                tracing::info!(provider = %creds.provider, outcome = %entry["outcome"], "qoder-checkin");
            }
        }
        if toggle(&state, "minimaxCheckin") {
            for creds in active_accounts(&state, &MINIMAX_PROVIDERS) {
                if creds.auth_type != "oauth" {
                    continue;
                }
                let entry = check_minimax(&state, &creds).await;
                tracing::info!(provider = %creds.provider, outcome = %entry["outcome"], "minimax-checkin");
            }
        }
        tokio::time::sleep(std::time::Duration::from_mins(30)).await;
    }
}

// --- MiniMax Code provider: device OAuth, models, chat ---

fn random_alnum(n: usize) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    use std::io::Read;
    let mut buf = vec![0u8; n];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut buf);
    }
    buf.iter()
        .map(|b| CHARS[*b as usize % CHARS.len()] as char)
        .collect()
}

fn sha256_b64url(s: &str) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    use sha2::Digest;
    let digest = sha2::Sha256::digest(s.as_bytes());
    let mut out = String::new();
    for chunk in digest.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(T[(b[0] >> 2) as usize] as char);
        out.push(T[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(T[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(T[(b[2] & 63) as usize] as char);
        }
    }
    out
}

async fn form_post(url: &str, fields: &[(&str, &str)]) -> Result<(u16, Value), String> {
    let body = fields
        .iter()
        .map(|(k, v)| format!("{}={}", form_escape(k), form_escape(v)))
        .collect::<Vec<_>>()
        .join("&");
    let resp = client()?
        .post(url)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    bounded_json(resp).await
}

struct MiniMaxDeviceSession {
    provider: String,
    verifier: String,
    device_code: String,
    poll_by_user: bool,
    expires_at_ms: i64,
}

fn minimax_device_sessions() -> &'static Mutex<BTreeMap<String, MiniMaxDeviceSession>> {
    static SESSIONS: OnceLock<Mutex<BTreeMap<String, MiniMaxDeviceSession>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Device start; verifier + device code stay server-side in
/// the session (Kiro pattern) — dashboard gets an opaque id.
pub(crate) async fn minimax_device_start(provider: &str) -> Result<Value, (u16, String)> {
    let site = minimax_site(provider).ok_or((400, "unknown MiniMax Code site".into()))?;
    let verifier = random_alnum(64);
    let challenge = sha256_b64url(&verifier);
    let (status, body) = form_post(
        &format!("{}/oauth2/device/code", site.account),
        &[
            ("client_id", "mcode-public"),
            ("scope", "agent.default"),
            ("audience", "agent-backend"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ],
    )
    .await
    .map_err(|e| (502, e))?;
    if status >= 400 {
        return Err((502, format!("MiniMax device start HTTP {status}")));
    }
    let user_code = body["user_code"].as_str().unwrap_or_default().to_string();
    let device_code = body["device_code"].as_str().unwrap_or_default().to_string();
    let poll_by_user = device_code.is_empty();
    let verification = [
        "verification_uri_complete",
        "verification_uri",
        "verification_url",
    ]
    .iter()
    .find_map(|k| body[*k].as_str().filter(|s| !s.is_empty()))
    .unwrap_or_default()
    .to_string();
    let expires = body["expires_in"]
        .as_i64()
        .filter(|n| *n > 0)
        .unwrap_or(600);
    let mut interval = body["interval"].as_i64().filter(|n| *n > 0).unwrap_or(5);
    if poll_by_user && interval >= 60 {
        interval = (interval + 500) / 1000;
    }
    let session = random_alnum(32);
    if let Ok(mut map) = minimax_device_sessions().lock() {
        let now = crate::now_ms();
        map.retain(|_, s| s.expires_at_ms > now);
        map.insert(
            session.clone(),
            MiniMaxDeviceSession {
                provider: provider.to_string(),
                verifier,
                device_code: if poll_by_user {
                    user_code.clone()
                } else {
                    device_code
                },
                poll_by_user,
                expires_at_ms: now + expires * 1000,
            },
        );
    }
    // Same wire shape as Kiro device start: the dashboard
    // device flow reads snake_case + opaque session id.
    Ok(json!({"provider": provider, "device_code": session,
        "user_code": user_code, "verification_uri": verification,
        "verification_uri_complete": verification,
        "expires_in": expires, "interval": interval,
        "session": session}))
}

pub(crate) async fn minimax_device_poll(
    state: &AppState,
    session: &str,
) -> Result<Value, (u16, String)> {
    let (provider, code, verifier, poll_by_user) = {
        let map = minimax_device_sessions()
            .lock()
            .map_err(|_| (500, "MiniMax session store unavailable".to_string()))?;
        let found = map
            .get(session)
            .ok_or((400, "unknown or expired device session".to_string()))?;
        if found.expires_at_ms <= crate::now_ms() {
            return Err((400, "device session expired; start again".into()));
        }
        (
            found.provider.clone(),
            found.device_code.clone(),
            found.verifier.clone(),
            found.poll_by_user,
        )
    };
    let site = minimax_site(&provider).ok_or((400, "unknown MiniMax Code site".into()))?;
    let code_key = if poll_by_user {
        "user_code"
    } else {
        "device_code"
    };
    let (status, body) = form_post(
        &format!("{}/oauth2/token", site.account),
        &[
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("client_id", "mcode-public"),
            (code_key, &code),
            ("code_verifier", &verifier),
        ],
    )
    .await
    .map_err(|e| (502, e))?;
    let access = body["access_token"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if access.is_empty() {
        let pending = body["status"].as_str().unwrap_or_default();
        let error = body["error"].as_str().unwrap_or_default();
        let state_name = match (pending, error) {
            ("pending", _) | (_, "authorization_pending") => "pending",
            ("slow_down", _) | (_, "slow_down") => "slow_down",
            ("denied" | "access_denied", _) | (_, "access_denied") => "denied",
            ("expired" | "expired_token", _) | (_, "expired_token") => "expired",
            _ => "pending",
        };
        let _ = status;
        if matches!(state_name, "denied" | "expired")
            && let Ok(mut map) = minimax_device_sessions().lock()
        {
            map.remove(session);
        }
        return Ok(json!({"status": state_name, "provider": provider}));
    }
    let refresh = body["refresh_token"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let expires_in = body["expires_in"]
        .as_i64()
        .filter(|n| *n > 0)
        .unwrap_or(3600);
    let mut guard = state
        .providers
        .lock()
        .map_err(|_| (500, "providers store unavailable".into()))?;
    let store = guard
        .as_mut()
        .ok_or((500, "providers store unavailable".into()))?;
    let id = store
        .import_oauth(
            &crate::providers::oauth::OAuthImport {
                id_prefix: &format!("{provider}-"),
                provider: &provider,
                auth_type: "oauth",
                name: if provider == "minimax-code" {
                    "MiniMax Code"
                } else {
                    "MiniMax Code (Global)"
                },
                access: &access,
                refresh: &refresh,
                email: "",
                machine_id: "",
                expires_at_ms: crate::now_ms() + expires_in * 1000,
                data: "{}",
            },
            crate::now_ms(),
        )
        .map_err(|e| (e.status, e.body.to_string()))?;
    drop(guard);
    if let Ok(mut map) = minimax_device_sessions().lock() {
        map.remove(session);
    }
    Ok(json!({"status": "authorized", "provider": provider, "connectionId": id}))
}

pub(crate) fn minimax_models(provider: &str) -> Vec<crate::ModelDef> {
    let alias = if provider == "minimax-code" {
        "mmc"
    } else {
        "mmg"
    };
    MINIMAX_MODELS
        .iter()
        .map(|(id, ctx, out, vision)| crate::ModelDef {
            id: format!("{alias}/{id}"),
            name: (*id).to_string(),
            source: provider.to_string(),
            reasoning: true,
            context_window: i64::try_from(*ctx).unwrap_or(i64::MAX),
            max_tokens: i64::try_from(*out).unwrap_or(i64::MAX),
            input: if *vision {
                vec!["text".into(), "image".into()]
            } else {
                vec!["text".into()]
            },
            supports_tools: Some(true),
            paid: true,
            ..Default::default()
        })
        .collect()
}

pub(crate) fn minimax_fetch_models_all(
    state: &AppState,
    provider: &str,
) -> Vec<(String, Result<Vec<crate::ModelDef>, String>)> {
    active_accounts(state, &[provider])
        .into_iter()
        .map(|creds| (creds.id.clone(), Ok(minimax_models(provider))))
        .collect()
}

fn minimax_convert(status: u16, bytes: Vec<u8>, stream: bool, bare: &str) -> (u16, Vec<u8>) {
    let out_body = if (200..300).contains(&status) {
        if stream {
            router_translator::anthropic::anthropic_sse_to_chat_sse(&bytes, bare)
        } else {
            let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let tt = router_translator::value::Value::parse(&v.to_string())
                .unwrap_or(router_translator::value::Value::Null);
            router_translator::anthropic::anthropic_response_to_chat(&tt, bare)
                .to_json_string()
                .into_bytes()
        }
    } else if matches!(status, 402 | 403)
        && [
            // Go `quotaWordRE` verbatim, CJK terms included:
            // MiniMax answers in the account's own language.
            "insufficient",
            "balance",
            "credit",
            "quota",
            "exhaust",
            "limit",
            "余额",
            "积分",
            "额度",
            "不足",
            "用完",
            "上限",
        ]
        .iter()
        .any(|w| String::from_utf8_lossy(&bytes).to_lowercase().contains(w))
    {
        // Preserve the upstream message (Go `quotaRateLimitBody`):
        // a bare "usage limit reached" hides whether credits or
        // an M Plan window ran out.
        let raw = String::from_utf8_lossy(&bytes);
        let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        let msg = [
            parsed["error"]["message"].as_str(),
            parsed["message"].as_str(),
            parsed["msg"].as_str(),
            parsed["base_resp"]["status_msg"].as_str(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map_or_else(|| raw.trim().to_string(), str::to_string);
        json!({"type":"error","error":{"message":format!("usage limit reached: {msg}"),
            "type":"rate_limit_error"}})
        .to_string()
        .into_bytes()
    } else {
        bytes
    };
    let out_status =
        if matches!(status, 402 | 403) && out_body.windows(16).any(|w| w == b"rate_limit_error") {
            429
        } else {
            status
        };
    (out_status, out_body)
}

/// `MiniMax-M4` takes `output_config.effort` verbatim
/// (`max` stays `max`); other `MiniMax` models reject it,
/// so effort maps to a thinking budget instead of being
/// dropped. Budget stays below `max_tokens`.
fn minimax_body(mut body: Value, parsed: &Value, bare: &str) -> Value {
    if bare == "MiniMax-M4" {
        return body;
    }
    let effort = crate::forward::log_detail::effort_level_serde(parsed);
    if let Some(obj) = body.as_object_mut() {
        obj.remove("output_config");
        if matches!(effort.as_str(), "none" | "off" | "disabled") {
            obj.insert(
                "thinking".to_string(),
                serde_json::json!({"type": "disabled"}),
            );
        } else if let Some(budget) = crate::forward::log_detail::effort_budget(&effort) {
            let max_tokens = obj
                .get("max_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(4096);
            let budget = budget.min((max_tokens - 1024).max(1024));
            obj.insert(
                "thinking".to_string(),
                serde_json::json!({"type": "enabled", "budget_tokens": budget}),
            );
        }
    }
    body
}

async fn minimax_dial(
    site: &MiniMaxSite,
    token: &str,
    parsed: &Value,
    bare: &str,
    capture: &crate::ProviderCapture,
    disable_fallback: bool,
) -> Result<wreq::Response, Box<crate::ForwardError>> {
    let chat_tt = router_translator::value::Value::parse(&parsed.to_string())
        .unwrap_or(router_translator::value::Value::Null);
    let anthropic = router_translator::anthropic::chat_request_to_anthropic(&chat_tt, bare);
    let body: Value = serde_json::from_str(&anthropic.to_json_string()).unwrap_or(Value::Null);
    let body = minimax_body(body, parsed, bare);
    let stream = parsed["stream"] == true;
    crate::capture_provider_request_url(
        capture,
        site.chat,
        body.to_string().as_bytes(),
        [
            ("content-type".to_string(), "application/json".to_string()),
            (
                "authorization".to_string(),
                format!("Bearer {}", token.trim()),
            ),
            ("x-api-key".to_string(), "sk-xxx".to_string()),
            ("user-agent".to_string(), "MiniMaxAgent".to_string()),
            ("x-mavis-agent-id".to_string(), "main".to_string()),
            ("anthropic-version".to_string(), "2023-06-01".to_string()),
            (
                "accept".to_string(),
                if stream {
                    "text/event-stream".to_string()
                } else {
                    "application/json".to_string()
                },
            ),
        ]
        .into_iter()
        .collect(),
    );
    // Chat bound is 120s like other buffered lanes:
    // the shared client() 20s total (check-in shaped)
    // cut long MiniMax generations as upstream-ended.
    let request = client()
        .map_err(|e| crate::forward_error(502, e))?
        .post(site.chat)
        .timeout(std::time::Duration::from_secs(120))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {}", token.trim()))
        .header("x-api-key", "sk-xxx")
        .header("user-agent", "MiniMaxAgent")
        .header("x-mavis-agent-id", "main")
        .header("anthropic-version", "2023-06-01")
        .header("x-mavis-timezone-offset", tz_offset_negated().to_string())
        .header("x-mavis-session-id", random_alnum(32))
        .header(
            "accept",
            if stream {
                "text/event-stream"
            } else {
                "application/json"
            },
        )
        .body(body.to_string());
    minimax_send_retry(request, disable_fallback).await
}

/// Pre-response connect failure redials identical.
async fn minimax_send_retry(
    request: wreq::RequestBuilder,
    disable_fallback: bool,
) -> Result<wreq::Response, Box<crate::ForwardError>> {
    use crate::forward::stream::{
        connect_retries, connect_retry_delay, is_connect_failure, transport_label,
    };
    let mut request = request;
    let mut attempt = 0usize;
    loop {
        let retry = request.try_clone();
        match request.send().await {
            Ok(response) => return Ok(response),
            Err(e) if is_connect_failure(&e) && attempt < connect_retries(disable_fallback) => {
                let Some(next) = retry else {
                    return Err(crate::forward_error(
                        502,
                        format!("minimax upstream request failed ({})", transport_label(&e)),
                    ));
                };
                tracing::warn!(
                    attempt,
                    kind = transport_label(&e),
                    "minimax connect failed; redialing"
                );
                tokio::time::sleep(connect_retry_delay(attempt)).await;
                attempt += 1;
                request = next;
            }
            Err(e) => {
                return Err(crate::forward_error(
                    502,
                    format!("minimax upstream request failed ({})", transport_label(&e)),
                ));
            }
        }
    }
}

fn minimax_reply(
    model: &crate::ModelDef,
    provider: &str,
    connection_id: &str,
    status: u16,
    content_type: &str,
    body: Vec<u8>,
) -> crate::UpstreamReply {
    crate::UpstreamReply {
        status,
        content_type: Some(content_type.into()),
        headers: std::collections::BTreeMap::new(),
        body,
        model_id: model.id.clone(),
        source: provider.to_string(),
        connection_id: connection_id.to_string(),
        responses_wire: false,
        extra_activity: vec![],
        guardrail_stream_block: false,
        warp: crate::WarpMark::new(false, false),
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        provider_response_payload: String::new(),
    }
}

fn minimax_error_reply(
    model: &crate::ModelDef,
    provider: &str,
    connection_id: &str,
    message: &str,
) -> crate::UpstreamReply {
    minimax_reply(
        model,
        provider,
        connection_id,
        502,
        "application/json",
        json!({"error":{"message":message}})
            .to_string()
            .into_bytes(),
    )
}

/// Buffered chat send (Anthropic Messages on mavis).
fn minimax_accounts(
    state: &AppState,
    provider: &str,
    disable_fallback: bool,
) -> Vec<OAuthCredentials> {
    let accounts: Vec<OAuthCredentials> = crate::forward::send::strategy_ordered(
        state,
        provider,
        active_accounts(state, &[provider])
            .into_iter()
            .filter(|c| c.auth_type == "oauth" && !c.access.trim().is_empty())
            .collect(),
        disable_fallback,
    );
    state.ordered_accounts(accounts, |c| &c.id)
}

pub(crate) async fn minimax_send_chat(
    state: &AppState,
    model: &crate::ModelDef,
    parsed: &Value,
    disable_fallback: bool,
    capture: &crate::ProviderCapture,
) -> Result<crate::UpstreamReply, Box<crate::ForwardError>> {
    let provider = model.source.clone();
    let site = minimax_site(&provider)
        .ok_or_else(|| crate::forward_error(400, "unknown MiniMax Code site".into()))?;
    let bare = model.id.rsplit('/').next().unwrap_or(&model.id).to_string();
    let accounts = minimax_accounts(state, &provider, disable_fallback);
    if accounts.is_empty() {
        return Err(crate::forward_error(
            401,
            format!("no active {provider} connection; connect first"),
        ));
    }
    let tries = accounts.len();
    let mut last: Option<crate::UpstreamReply> = None;
    for creds in accounts.iter().take(tries) {
        let mut token = creds.access.clone();
        if creds.expires_at_ms > 0
            && creds.expires_at_ms - crate::now_ms() < 600_000
            && let Ok(new) = minimax_refresh(state, creds).await
        {
            token = new;
        }
        for attempt in 0..2 {
            let stream = parsed["stream"] == true;
            let resp = minimax_dial(&site, &token, parsed, &bare, capture, disable_fallback).await;
            let resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    last = Some(minimax_error_reply(model, &provider, &creds.id, &e.message));
                    break;
                }
            };
            let status = resp.status().as_u16();
            let bytes = match resp.bytes().await {
                Ok(bytes) => bytes.to_vec(),
                Err(e) => {
                    // Mid-body cut is a named 502 leg,
                    // never a silently truncated reply.
                    last = Some(minimax_error_reply(
                        model,
                        &provider,
                        &creds.id,
                        &format!(
                            "minimax upstream read failed ({})",
                            crate::forward::stream::transport_label(&e)
                        ),
                    ));
                    break;
                }
            };
            if status == 401
                && attempt == 0
                && !disable_fallback
                && let Ok(new) = minimax_refresh(state, creds).await
            {
                token = new;
                continue;
            }
            crate::capture_provider_response(capture, &bytes);
            let (out_status, out_body) = minimax_convert(status, bytes, stream, &bare);
            let reply = minimax_reply(
                model,
                &provider,
                &creds.id,
                out_status,
                if stream && (200..300).contains(&status) {
                    "text/event-stream"
                } else {
                    "application/json"
                },
                out_body,
            );
            if (200..300).contains(&status)
                && !crate::failover::connection_retryable(
                    reply.status,
                    &reply.body,
                    reply.content_type.as_deref(),
                )
            {
                state.clear_banned(&creds.id);
                return Ok(reply);
            }
            // Plain request-shaped 4xx (400 bad request)
            // is terminal: every account rejects it
            // identically, so do not dial them all.
            if !crate::failover::connection_retryable(
                reply.status,
                &reply.body,
                reply.content_type.as_deref(),
            ) {
                return Ok(reply);
            }
            state.park_reply(&creds.id, reply.status, &reply.body, None);
            last = Some(reply);
            break;
        }
    }
    Ok(last.expect("at least one account"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimax_effort_max_m4_verbatim_others_budget() {
        let parsed = json!({"reasoning_effort":"max"});
        let m4 = minimax_body(
            json!({"max_tokens":8192,"output_config":{"effort":"max"}}),
            &parsed,
            "MiniMax-M4",
        );
        assert_eq!(m4["output_config"]["effort"], "max");
        let m3 = minimax_body(
            json!({"max_tokens":8192,"output_config":{"effort":"max"}}),
            &parsed,
            "MiniMax-M3",
        );
        assert!(m3.get("output_config").is_none());
        assert_eq!(m3["thinking"]["type"], "enabled");
        assert!(m3["thinking"]["budget_tokens"].as_i64().unwrap() < 8192);
    }

    #[test]
    fn md5_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn qoder_evaluate() {
        let list = json!({"campaigns":[
            {"campaignId":"a","actionType":"CLAIM_BENEFIT","claimStatus":"CLAIMABLE","startAt":0,"endAt":9_999_999_999_i64,"benefit":{"amount":5}},
            {"campaignId":"b","actionType":"OTHER","claimStatus":"CLAIMABLE"}]});
        assert_eq!(evaluate_qoder(&list, 100).0, "claim");
        assert_eq!(evaluate_qoder(&json!({"campaigns":[]}), 0).0, "inactive");
    }

    #[test]
    fn minimax_usage_limit_convert() {
        // CJK quota words classify, upstream message preserved.
        let (status, body) = minimax_convert(
            403,
            json!({"error": {"message": "积分不足，请充值"}})
                .to_string()
                .into_bytes(),
            false,
            "MiniMax-M3",
        );
        assert_eq!(status, 429);
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("usage limit reached: 积分不足"), "{text}");
        // Non-quota 403 passes through untouched.
        let (status, _) = minimax_convert(
            403,
            br#"{"error":{"message":"forbidden model"}}"#.to_vec(),
            false,
            "MiniMax-M3",
        );
        assert_eq!(status, 403);
    }

    #[test]
    fn minimax_panel() {
        let days: Vec<Value> = (1..=7)
            .map(|i| json!({"day_no":i,"is_today":i==3,"status":match i.cmp(&3){std::cmp::Ordering::Less=>3,std::cmp::Ordering::Equal=>2,std::cmp::Ordering::Greater=>1},"points":20}))
            .collect();
        let (outcome, _, streak, claim) =
            evaluate_minimax_panel(&json!({"data":{"days":days}})).expect("panel");
        assert!(claim && streak == 2 && outcome.is_empty());
        assert_eq!(
            evaluate_minimax_claim(&json!({"data":{"claim_result":1,"points":20}}), 2)
                .expect("claim"),
            ("claimed".to_string(), 20.0, 3)
        );
        // Float/string numerics (Go usageNum parity) and the
        // required IANA timezone_id in the check-in query.
        let days: Vec<Value> = (1..=7)
            .map(|i| json!({"day_no":f64::from(i),"is_today":i==1,"status":if i==1 {json!(2.0)} else {json!("1")},"points":"20"}))
            .collect();
        let (_, _, _, claim) =
            evaluate_minimax_panel(&json!({"data":{"days":days}})).expect("float panel");
        assert!(claim);
        let query = checkin_query();
        let tz = query
            .iter()
            .find(|(k, _)| *k == "timezone_id")
            .map_or_default(|(_, v)| v.as_str());
        assert!(tz.contains('/'), "timezone_id must be IANA: {tz}");
    }

    #[test]
    fn minimax_checkin_ineligible_codes() {
        // Device reply: HTTP 200 + base_resp 1406010471. The
        // code must survive the envelope read and classify
        // as ineligible on Global, never as a failure.
        let env = json!({"base_resp": {
            "status_code": 1_406_010_471_i64,
            "status_msg": "Daily check-in Credits are currently unavailable for this account.",
        }});
        let (code, msg) = minimax_envelope_error(&env).expect("envelope");
        assert_eq!(code, GLOBAL_CHECKIN_UNAVAILABLE_CODE);
        let global = minimax_site("minimax-code-global").expect("site");
        let message =
            minimax_checkin_ineligible(&global, &format!("{msg} (code {code})")).expect("classify");
        assert!(message.contains("unavailable for this account"));
        assert!(message.contains("1406010471"));
        // Same code on the China site is not this outcome.
        let cn = minimax_site("minimax-code").expect("site");
        assert!(minimax_checkin_ineligible(&cn, &format!("{msg} (code {code})")).is_none());
        // Paid-plan 500 envelope keeps its code too.
        let env = json!({"statusInfo": {"code": 1_406_011_050_i64, "message": "paid only"}});
        assert_eq!(
            minimax_envelope_error(&env),
            Some((GLOBAL_CHECKIN_PAID_CODE, "paid only".to_string()))
        );
        assert!(minimax_envelope_error(&json!({"data": {}})).is_none());
    }
}
