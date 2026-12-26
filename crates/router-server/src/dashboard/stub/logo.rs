use crate::dashboard::writes::{WriteOutcome, error};

// ---------- logo ----------

/// Accepted logo extensions -> media type (Go map).
pub const LOGO_EXTENSIONS: [(&str, &str); 5] = [
    (".png", "image/png"),
    (".svg", "image/svg+xml"),
    (".webp", "image/webp"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
];
/// Logo size cap (2MiB).
pub const LOGO_MAX_BYTES: usize = 2 << 20;

/// Media type for a logo extension, if accepted.
#[must_use]
pub fn logo_media_type(ext: &str) -> Option<&'static str> {
    LOGO_EXTENSIONS
        .iter()
        .find(|(candidate, _)| *candidate == ext)
        .map(|(_, media)| *media)
}

/// One parsed multipart file part.
pub struct LogoUpload {
    pub ext: String,
    pub bytes: Vec<u8>,
}

/// Minimal multipart/form-data reader for the single `file`
/// field (no new dependency for one upload slot). Errors
/// are Go's messages.
///
/// # Errors
/// A 400 `WriteOutcome` when `content_type` carries no multipart
/// boundary, the `file` part's filename extension is not PNG, SVG,
/// `WebP`, or `JPEG`, the file exceeds 2 `MiB`, or no `file` field exists
/// in the form at all.
pub fn parse_logo_multipart(
    content_type: &str,
    body: &[u8],
) -> Result<LogoUpload, Box<WriteOutcome>> {
    let Some(boundary) = multipart_boundary(content_type) else {
        return Err(boxed_error(
            "failed to parse multipart form: no multipart boundary",
        ));
    };
    let delimiter = format!("--{boundary}").into_bytes();
    for part in split_multipart_parts(body, &delimiter) {
        if let Some(upload) = parse_file_part(part) {
            return upload;
        }
    }
    Err(boxed_error("missing 'file' field in multipart form"))
}

fn boxed_error(message: &str) -> Box<WriteOutcome> {
    Box::new(error(400, message))
}

fn multipart_boundary(content_type: &str) -> Option<String> {
    content_type
        .split(';')
        .find_map(|part| part.trim().strip_prefix("boundary="))
        .map(|value| value.trim_matches('"').to_string())
        .filter(|boundary| !boundary.is_empty())
}

fn split_multipart_parts<'a>(body: &'a [u8], delimiter: &[u8]) -> Vec<&'a [u8]> {
    let mut parts: Vec<&[u8]> = Vec::new();
    let mut start = 0;
    while let Some(pos) = find_subslice(&body[start..], delimiter) {
        let at = start + pos;
        if at > start {
            parts.push(&body[start..at]);
        }
        start = at + delimiter.len();
    }
    parts.push(&body[start..]);
    parts
}

/// One multipart part: `None` when it is not the `file`
/// field, otherwise the validated upload or its 400.
fn parse_file_part(part: &[u8]) -> Option<Result<LogoUpload, Box<WriteOutcome>>> {
    let part = part
        .strip_prefix(b"\r\n")
        .or_else(|| part.strip_prefix(b"\n"))
        .unwrap_or(part);
    let split = find_subslice(part, b"\r\n\r\n")
        .map(|at| (at, at + 4))
        .or_else(|| find_subslice(part, b"\n\n").map(|at| (at, at + 2)))?;
    let headers = String::from_utf8_lossy(&part[..split.0]).to_ascii_lowercase();
    if !headers.contains("name=\"file\"") {
        return None;
    }
    let filename = headers
        .split("filename=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_default();
    let ext = filename
        .rsplit('.')
        .next()
        .map_or_else(String::new, |ext| format!(".{}", ext.to_ascii_lowercase()));
    if logo_media_type(&ext).is_none() {
        return Some(Err(boxed_error(
            "logo must be a PNG, SVG, WebP or JPEG image",
        )));
    }
    let mut bytes = &part[split.1..];
    if let Some(stripped) = bytes.strip_suffix(b"\r\n") {
        bytes = stripped;
    } else if let Some(stripped) = bytes.strip_suffix(b"\n") {
        bytes = stripped;
    }
    if bytes.len() > LOGO_MAX_BYTES {
        return Some(Err(boxed_error("logo must be 2 MB or smaller")));
    }
    Some(Ok(LogoUpload {
        ext,
        bytes: bytes.to_vec(),
    }))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
