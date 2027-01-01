//! Multipart media lane (M4): `POST
//! /v1/audio/transcriptions`, `/v1/audio/translations`,
//! `/v1/images/edits` as generic OpenAI-shaped
//! passthrough to custom provider nodes. The body is
//! parsed into parts (never forwarded raw: the `model`
//! field must be rewritten to the bare upstream id per
//! combo member), capped, then rebuilt per attempt by
//! `forward::custom::send_custom_multipart` over the
//! pinned SSRF connection walk. Auth, governance,
//! activity and combo failover are the JSON media lane's
//! (`forward::media`); inbound guardrails scan the text
//! fields (`prompt`) like chat.

use crate::forward::custom::MultipartPart;
use crate::forward::media::{
    IMAGE_EDITS, Lane, TRANSCRIPTIONS, TRANSLATIONS, govern_record, relabel_model, resolve_queue,
};
use crate::{
    AppState, AuthLane, CallerHeaders, ForwardError, HttpRequest, Response, TtValue, UpstreamReply,
    authenticate, error_response, forward_error, governance_refusal, guardrails_apply, header,
    reply_response,
};

/// Caps (Go `media_caps.go`): route body 32MiB (actix
/// `PayloadConfig` on the resource), each file part
/// 25MiB, at most 8 file items; named 413s.
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 25 * 1024 * 1024;
const MAX_ITEMS: usize = 8;
const MAX_PROMPT_CHARS: usize = 32_000;

fn boundary(content_type: &str) -> Option<String> {
    for param in content_type.split(';').skip(1) {
        let param = param.trim();
        if let Some(value) = param.strip_prefix("boundary=") {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() && value.len() <= 200 {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn disposition_param(disposition: &str, key: &str) -> Option<String> {
    for param in disposition.split(';').skip(1) {
        let param = param.trim();
        if let Some(value) = param.strip_prefix(key).and_then(|v| v.strip_prefix('=')) {
            return Some(value.trim().trim_matches('"').to_string());
        }
    }
    None
}

/// Parse a multipart body into parts. Delimiter lines
/// are `--boundary` at a line start; part data is the
/// bytes between the blank line and the CRLF before the
/// next delimiter, preserved opaque.
fn parse_multipart(content_type: &str, body: &[u8]) -> Result<Vec<MultipartPart>, String> {
    let boundary = boundary(content_type)
        .ok_or_else(|| "failed to parse multipart form: no multipart boundary".to_string())?;
    let delimiter = format!("--{boundary}").into_bytes();
    let mut parts = Vec::new();
    let mut cursor = 0;
    loop {
        // Find the next delimiter at a line start.
        let mut found = None;
        let mut at = cursor;
        while at + delimiter.len() <= body.len() {
            if body[at..].starts_with(&delimiter) && (at == 0 || body[at - 1] == b'\n') {
                found = Some(at);
                break;
            }
            at += 1;
        }
        let Some(start) = found else {
            return Err("failed to parse multipart form: no closing boundary".to_string());
        };
        let after = start + delimiter.len();
        if body[after..].starts_with(b"--") {
            return Ok(parts);
        }
        let headers_start = if body[after..].starts_with(b"\r\n") {
            after + 2
        } else if body[after..].starts_with(b"\n") {
            after + 1
        } else {
            return Err("failed to parse multipart form: malformed part".to_string());
        };
        let Some(headers_len) = body[headers_start..]
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|pos| (pos, 4))
            .or_else(|| {
                body[headers_start..]
                    .windows(2)
                    .position(|w| w == b"\n\n")
                    .map(|pos| (pos, 2))
            })
        else {
            return Err("failed to parse multipart form: malformed part headers".to_string());
        };
        let headers = String::from_utf8_lossy(&body[headers_start..headers_start + headers_len.0])
            .to_string();
        let data_start = headers_start + headers_len.0 + headers_len.1;
        // Data ends at the CRLF/LF before the next delimiter.
        let mut end = None;
        let mut at = data_start;
        while at + delimiter.len() <= body.len() {
            if body[at..].starts_with(&delimiter) && at > 0 && body[at - 1] == b'\n' {
                // Empty part: delimiter immediately after
                // the header blank line, so the CRLF before
                // it is the blank line itself and
                // data_end would precede data_start.
                // That is empty data, not a panic.
                end = Some(if at == data_start {
                    data_start
                } else if at >= 2 && body[at - 2] == b'\r' {
                    at - 2
                } else {
                    at - 1
                });
                cursor = at;
                break;
            }
            at += 1;
        }
        let Some(data_end) = end else {
            return Err("failed to parse multipart form: no closing boundary".to_string());
        };
        let mut name = None;
        let mut filename = None;
        let mut part_type = None;
        for line in headers.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            match key.trim().to_ascii_lowercase().as_str() {
                "content-disposition" => {
                    name = disposition_param(value, "name");
                    filename = disposition_param(value, "filename");
                }
                "content-type" => part_type = Some(value.trim().to_string()),
                _ => {}
            }
        }
        let Some(name) = name.filter(|n| !n.is_empty()) else {
            return Err("failed to parse multipart form: part without name".to_string());
        };
        let Some(data) = body.get(data_start..data_end) else {
            return Err("failed to parse multipart form: malformed part".to_string());
        };
        parts.push(MultipartPart {
            name,
            filename,
            content_type: part_type,
            data: data.to_vec(),
        });
    }
}

fn text_field<'a>(parts: &'a [MultipartPart], name: &str) -> Option<&'a str> {
    parts
        .iter()
        .find(|part| part.name == name && part.filename.is_none())
        .and_then(|part| std::str::from_utf8(&part.data).ok())
}

/// Validate parts for one lane: model + file/image part
/// required, item/file caps named 413, lane field values
/// (`response_format`, edits `n`/`size`, prompt) checked.
/// Unknown fields pass opaque.
fn reject_duplicates(parts: &[MultipartPart]) -> Result<(), (i64, String)> {
    let mut seen_text: Vec<&str> = Vec::new();
    let mut seen_singleton_file: Vec<&str> = Vec::new();
    for part in parts {
        if part.filename.is_none() {
            if seen_text.contains(&part.name.as_str()) {
                return Err((400, format!("duplicate field: {}", part.name)));
            }
            seen_text.push(&part.name);
        } else if matches!(part.name.as_str(), "file" | "mask") {
            if seen_singleton_file.contains(&part.name.as_str()) {
                return Err((400, format!("duplicate field: {}", part.name)));
            }
            seen_singleton_file.push(&part.name);
        }
    }
    Ok(())
}

fn validate(lane: Lane, parts: &[MultipartPart]) -> Result<String, (i64, String)> {
    // Duplicate fields: validation/guardrails judge the
    // first text field while every part is forwarded, so
    // a second `prompt`/`n`/`response_format`/... would
    // bypass both if upstream takes the last. Reject
    // duplicate text fields and duplicate singleton
    // files (`file`, `mask`); repeated `image`/`image[]`
    // file items stay legal (item-capped below).
    reject_duplicates(parts)?;
    let model = text_field(parts, "model").unwrap_or_default().trim();
    if model.is_empty() {
        return Err((400, "model is required".to_string()));
    }
    let files: Vec<&MultipartPart> = parts
        .iter()
        .filter(|part| part.filename.is_some())
        .collect();
    if files.len() > MAX_ITEMS {
        return Err((
            413,
            format!("{} file items, cap is {MAX_ITEMS}", files.len()),
        ));
    }
    for file in &files {
        if file.data.len() > MAX_FILE_BYTES {
            return Err((
                413,
                format!(
                    "file {} is {} bytes, cap is {MAX_FILE_BYTES}",
                    file.filename.as_deref().unwrap_or_default(),
                    file.data.len()
                ),
            ));
        }
        if file.data.is_empty() {
            return Err((400, "file is empty".to_string()));
        }
    }
    if lane.kind == "stt" {
        if !files.iter().any(|part| part.name == "file") {
            return Err((400, "file is required".to_string()));
        }
        if let Some(format) = text_field(parts, "response_format")
            && !matches!(format, "json" | "text" | "srt" | "verbose_json" | "vtt")
        {
            return Err((
                400,
                "response_format must be json, text, srt, verbose_json or vtt".to_string(),
            ));
        }
    } else {
        // Image edits: `image` (or `image[]`) + prompt.
        if !files
            .iter()
            .any(|part| part.name == "image" || part.name == "image[]")
        {
            return Err((400, "image is required".to_string()));
        }
        let prompt = text_field(parts, "prompt").unwrap_or_default();
        if prompt.trim().is_empty() {
            return Err((400, "prompt is required".to_string()));
        }
        if prompt.chars().count() > MAX_PROMPT_CHARS {
            return Err((
                413,
                format!(
                    "prompt has {} chars, cap is {MAX_PROMPT_CHARS}",
                    prompt.chars().count()
                ),
            ));
        }
        if let Some(n) = text_field(parts, "n") {
            let Ok(n) = n.trim().parse::<i64>() else {
                return Err((400, "n must be an integer".to_string()));
            };
            if n < 1 {
                return Err((400, "n must be at least 1".to_string()));
            }
            if n > 8 {
                return Err((413, format!("n is {n}, cap is 8")));
            }
        }
        if let Some(size) = text_field(parts, "size")
            && size != "auto"
        {
            let sides = size
                .split_once('x')
                .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)));
            let Some((width, height)) = sides else {
                return Err((400, "size must be auto or WxH".to_string()));
            };
            if width == 0 || height == 0 {
                return Err((400, "size sides must be positive".to_string()));
            }
            if width > 4096 || height > 4096 {
                return Err((413, format!("size {size} exceeds the 4096px side cap")));
            }
        }
        if let Some(format) = text_field(parts, "response_format")
            && !matches!(format, "url" | "b64_json")
        {
            return Err((400, "response_format must be url or b64_json".to_string()));
        }
    }
    Ok(model.to_string())
}

/// Walk the combo queue like the JSON lane: 429/5xx/
/// network fail over (connection walk inside
/// `send_custom_multipart`), success/other 4xx return.
async fn dispatch(
    state: &std::sync::Arc<AppState>,
    lane: Lane,
    parts: &[MultipartPart],
    requested: &str,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let disable_fallback = crate::forward::attempt::disable_fallback(state);
    let mut queue = resolve_queue(state, lane, requested, disable_fallback)?;
    if disable_fallback {
        queue.truncate(1);
    }
    let budget = super::send::WarpHopBudget::for_request(state, disable_fallback);
    let mut last_reply: Option<UpstreamReply> = None;
    let mut last_error: Option<Box<ForwardError>> = None;
    for model in &queue {
        let capture: crate::ProviderCapture = crate::new_provider_capture();
        let routed = super::send::warp_routed_for(state, &model.source);
        let egress = super::send::dispatch_egress(state, &model.source, &model.id, routed).await;
        let mut outcome = crate::forward::custom::send_custom_multipart(
            state,
            model,
            parts,
            lane.path,
            &budget,
            disable_fallback,
            &capture,
        )
        .await;
        super::send::stamp_warp_reply(&mut outcome, routed, &egress);
        super::send::stamp_provider_reply(&mut outcome, &capture);
        match outcome {
            Ok(reply) if reply.warp_429_terminal() => return Ok(reply),
            Ok(reply) if reply.status == 429 || reply.status >= 500 => {
                tracing::warn!(
                    model = %model.id,
                    status = reply.status,
                    kind = lane.kind,
                    "media member failed, trying next"
                );
                last_reply = Some(reply);
            }
            Ok(reply) => return Ok(reply),
            Err(error) => last_error = Some(error),
        }
    }
    if let Some(reply) = last_reply {
        return Ok(reply);
    }
    Err(last_error
        .unwrap_or_else(|| forward_error(502, format!("{}: no model available", lane.kind))))
}

async fn media_multipart(
    req: HttpRequest,
    state: std::sync::Arc<AppState>,
    caller_headers: CallerHeaders,
    body: actix_web::web::Bytes,
    lane: Lane,
) -> Response {
    let started = std::time::Instant::now();
    let identity = match authenticate(&state, &req, AuthLane::OpenAi, false) {
        Ok(identity) => identity,
        Err(refusal) => return *refusal,
    };
    if body.len() > MAX_BODY_BYTES {
        return error_response(
            413,
            "",
            &format!("body is {} bytes, cap is {MAX_BODY_BYTES}", body.len()),
            0,
        );
    }
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let mut parts = match parse_multipart(&content_type, &body) {
        Ok(parts) => parts,
        Err(message) => return error_response(400, "", &message, 0),
    };
    let requested = match validate(lane, &parts) {
        Ok(model) => model,
        Err((status, message)) => return error_response(status, "", &message, 0),
    };
    // Inbound guardrails scan the text prompt (edits
    // prompt, STT hint) like chat; a mask rewrites the
    // part, a block refuses before any dial.
    if let Some(prompt) = text_field(&parts, "prompt").map(str::to_string)
        && !prompt.is_empty()
    {
        let probe = TtValue::parse(&format!(
            "{{\"prompt\":{}}}",
            TtValue::from(prompt.as_str()).to_json_string()
        ))
        .map_or_else(|_| String::new(), |value| value.to_json_string());
        match guardrails_apply(&state, identity.as_ref(), probe) {
            Ok((scanned, _mask_allow)) => {
                if let Some(next) = TtValue::parse(&scanned)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("prompt")
                            .and_then(TtValue::as_str)
                            .map(str::to_string)
                    })
                    .filter(|next| *next != prompt)
                    && let Some(part) = parts
                        .iter_mut()
                        .find(|part| part.name == "prompt" && part.filename.is_none())
                {
                    part.data = next.into_bytes();
                }
            }
            Err(response) => return *response,
        }
    }
    let result = govern_record(
        &state,
        crate::forward::log_detail::LogDetail::capture_gated(
            &caller_headers,
            &router_translator::value::Value::Null,
            &state.activity.lock().map_or_else(
                |_| "full".to_string(),
                |store| store.retention_settings().mode.clone(),
            ),
        ),
        lane,
        &requested,
        started,
        identity.as_ref(),
        dispatch(&state, lane, &parts, &requested),
    )
    .await;
    match result {
        Ok(mut reply) => {
            relabel_model(&mut reply);
            reply_response(reply.status, reply.content_type.as_deref(), reply.body)
        }
        Err(e) if e.governance.is_some() => {
            governance_refusal(AuthLane::OpenAi, e.governance.as_deref().unwrap())
        }
        Err(e) => error_response(e.status, &e.typ, &e.message, e.retry_after_ms),
    }
}

pub(crate) async fn audio_transcriptions(
    req: HttpRequest,
    state: crate::State,
    caller_headers: CallerHeaders,
    body: actix_web::web::Bytes,
) -> Response {
    media_multipart(req, state.0, caller_headers, body, TRANSCRIPTIONS).await
}

pub(crate) async fn audio_translations(
    req: HttpRequest,
    state: crate::State,
    caller_headers: CallerHeaders,
    body: actix_web::web::Bytes,
) -> Response {
    media_multipart(req, state.0, caller_headers, body, TRANSLATIONS).await
}

pub(crate) async fn images_edits(
    req: HttpRequest,
    state: crate::State,
    caller_headers: CallerHeaders,
    body: actix_web::web::Bytes,
) -> Response {
    media_multipart(req, state.0, caller_headers, body, IMAGE_EDITS).await
}

#[cfg(test)]
mod tests {
    use super::*;

    type Part<'a> = (&'a str, Option<&'a str>, Option<&'a str>, &'a [u8]);

    fn body(parts: &[Part<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, filename, content_type, data) in parts {
            out.extend_from_slice(b"--abc\r\n");
            out.extend_from_slice(
                format!("content-disposition: form-data; name=\"{name}\"").as_bytes(),
            );
            if let Some(filename) = filename {
                out.extend_from_slice(format!("; filename=\"{filename}\"").as_bytes());
            }
            out.extend_from_slice(b"\r\n");
            if let Some(content_type) = content_type {
                out.extend_from_slice(format!("content-type: {content_type}\r\n").as_bytes());
            }
            out.extend_from_slice(b"\r\n");
            out.extend_from_slice(data);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"--abc--\r\n");
        out
    }

    const CT: &str = "multipart/form-data; boundary=abc";

    #[test]
    fn parse_preserves_parts_and_binary() {
        let raw = body(&[
            ("model", None, None, b"p/whisper-1"),
            (
                "file",
                Some("a.wav"),
                Some("audio/wav"),
                b"\x00\x01\r\n--not-boundary\xff",
            ),
            ("response_format", None, None, b"verbose_json"),
        ]);
        let parts = parse_multipart(CT, &raw).expect("parse");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[1].filename.as_deref(), Some("a.wav"));
        assert_eq!(parts[1].content_type.as_deref(), Some("audio/wav"));
        assert_eq!(parts[1].data, b"\x00\x01\r\n--not-boundary\xff");
        assert_eq!(
            validate(TRANSCRIPTIONS, &parts).expect("valid"),
            "p/whisper-1"
        );
        assert!(parse_multipart("application/json", &raw).is_err());
        assert!(parse_multipart(CT, b"--abc\r\nx").is_err());
    }

    #[test]
    fn validate_caps_and_required() {
        let no_file = parse_multipart(CT, &body(&[("model", None, None, b"p/m")])).expect("parse");
        assert_eq!(validate(TRANSCRIPTIONS, &no_file).unwrap_err().0, 400);
        let no_model =
            parse_multipart(CT, &body(&[("file", Some("a.wav"), None, b"x")])).expect("parse");
        assert_eq!(validate(TRANSCRIPTIONS, &no_model).unwrap_err().0, 400);
        let bad_format = parse_multipart(
            CT,
            &body(&[
                ("model", None, None, b"p/m"),
                ("file", Some("a.wav"), None, b"x"),
                ("response_format", None, None, b"yaml"),
            ]),
        )
        .expect("parse");
        assert_eq!(validate(TRANSCRIPTIONS, &bad_format).unwrap_err().0, 400);
        // 9 file items over the 8 cap: named 413.
        let mut many: Vec<Part<'_>> = vec![("model", None, None, b"p/m")];
        for _ in 0..9 {
            many.push(("image[]", Some("a.png"), None, b"x"));
        }
        many.push(("prompt", None, None, b"edit"));
        let many = parse_multipart(CT, &body(&many)).expect("parse");
        let (status, message) = validate(IMAGE_EDITS, &many).unwrap_err();
        assert_eq!(status, 413);
        assert!(message.contains("cap is 8"), "{message}");
        // Edits happy path + n cap.
        let edits = parse_multipart(
            CT,
            &body(&[
                ("model", None, None, b"p/img"),
                ("image", Some("a.png"), Some("image/png"), b"png"),
                ("prompt", None, None, b"make it blue"),
                ("n", None, None, b"9"),
            ]),
        )
        .expect("parse");
        assert_eq!(validate(IMAGE_EDITS, &edits).unwrap_err().0, 413);
    }

    #[test]
    fn parse_empty_part_no_panic() {
        // Delimiter immediately after the header blank
        // line (CRLF and LF forms): empty data.
        // No data and no CRLF before the next delimiter:
        // the exact data_end < data_start panic shape.
        let raw = b"--abc\r\ncontent-disposition: form-data; name=\"model\"\r\n\r\np/m\r\n--abc\r\ncontent-disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\n--abc\r\ncontent-disposition: form-data; name=\"prompt\"\r\n\r\n--abc--\r\n";
        let parts = parse_multipart(CT, raw).expect("parse empty parts");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[1].data, [] as [u8; 0]);
        assert_eq!(parts[2].data, [] as [u8; 0]);
        // Empty file is a named 400, not a crash.
        assert_eq!(validate(TRANSCRIPTIONS, &parts).unwrap_err().0, 400);
        let lf = b"--abc\ncontent-disposition: form-data; name=\"model\"\n\n--abc\ncontent-disposition: form-data; name=\"file\"; filename=\"a.wav\"\n\nx\n--abc--\n";
        let parts = parse_multipart(CT, lf).expect("parse LF empty part");
        assert_eq!(parts[0].data, [] as [u8; 0]);
        assert_eq!(parts[1].data, b"x");
    }

    #[test]
    fn validate_rejects_duplicate_fields() {
        // Second prompt/n/response_format would bypass
        // validation + guardrails (first judged, all
        // forwarded): named 400.
        for dup in [
            vec![
                ("model", None, None, &b"p/img"[..]),
                ("image", Some("a.png"), None, &b"png"[..]),
                ("prompt", None, None, &b"ok"[..]),
                ("prompt", None, None, &b"second"[..]),
            ],
            vec![
                ("model", None, None, &b"p/img"[..]),
                ("image", Some("a.png"), None, &b"png"[..]),
                ("prompt", None, None, &b"ok"[..]),
                ("n", None, None, &b"1"[..]),
                ("n", None, None, &b"99"[..]),
            ],
            vec![
                ("model", None, None, &b"p/m"[..]),
                ("file", Some("a.wav"), None, &b"x"[..]),
                ("file", Some("b.wav"), None, &b"y"[..]),
            ],
            vec![
                ("model", None, None, &b"p/m"[..]),
                ("model", None, None, &b"p/other"[..]),
                ("file", Some("a.wav"), None, &b"x"[..]),
            ],
        ] {
            let parts = parse_multipart(CT, &body(&dup)).expect("parse");
            let lane = if dup.iter().any(|(name, ..)| *name == "prompt") {
                IMAGE_EDITS
            } else {
                TRANSCRIPTIONS
            };
            let (status, message) = validate(lane, &parts).unwrap_err();
            assert_eq!(status, 400, "{message}");
            assert!(message.contains("duplicate field"), "{message}");
        }
        // Repeated image[] file items stay legal.
        let multi = parse_multipart(
            CT,
            &body(&[
                ("model", None, None, b"p/img"),
                ("image[]", Some("a.png"), None, b"a"),
                ("image[]", Some("b.png"), None, b"b"),
                ("prompt", None, None, b"edit"),
            ]),
        )
        .expect("parse");
        assert!(validate(IMAGE_EDITS, &multi).is_ok());
    }
}
