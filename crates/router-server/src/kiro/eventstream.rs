//! AWS `EventStream` binary framing (Kiro O2), clean-room
//! from the public AWS event-stream encoding spec: prelude
//! (total len, headers len, prelude CRC32), typed headers,
//! payload, message CRC32. Corrupt/truncated frames are
//! named errors, never silent partial success.

/// One decoded event: `:event-type` (or `:message-type`
/// fallback) + payload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub kind: String,
    pub message_type: String,
    pub payload: Vec<u8>,
}

const CRC_TABLE: [u32; 256] = build_table();

const fn build_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0u32;
    while i < 256 {
        let mut crc = i;
        let mut j = 0;
        while j < 8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
            j += 1;
        }
        table[i as usize] = crc;
        i += 1;
    }
    table
}

/// IEEE CRC32 (AWS event-stream checksum).
#[must_use]
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc = CRC_TABLE[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Decode every frame in `bytes`.
///
/// # Errors
/// Named framing error (truncated, bad CRC, bad header).
pub fn decode(bytes: &[u8]) -> Result<Vec<Event>, String> {
    let mut events = Vec::new();
    let mut offset = 0usize;
    while offset < bytes.len() {
        if bytes.len() - offset < 16 {
            return Err("kiro eventstream truncated prelude".into());
        }
        let total = be_u32(&bytes[offset..]) as usize;
        let headers_len = be_u32(&bytes[offset + 4..]) as usize;
        let prelude_crc = be_u32(&bytes[offset + 8..]);
        if crc32(&bytes[offset..offset + 8]) != prelude_crc {
            return Err("kiro eventstream prelude CRC mismatch".into());
        }
        if total < 16 + headers_len || offset + total > bytes.len() {
            return Err("kiro eventstream truncated frame".into());
        }
        let frame = &bytes[offset..offset + total];
        if crc32(&frame[..total - 4]) != be_u32(&frame[total - 4..]) {
            return Err("kiro eventstream message CRC mismatch".into());
        }
        let headers = parse_headers(&frame[12..12 + headers_len])?;
        let get = |name: &str| {
            headers
                .iter()
                .find(|(key, _)| key == name)
                .map_or_default(|(_, value)| value.clone())
        };
        events.push(Event {
            kind: get(":event-type"),
            message_type: get(":message-type"),
            payload: frame[12 + headers_len..total - 4].to_vec(),
        });
        offset += total;
    }
    Ok(events)
}

/// Decode complete frames from the front of `bytes`,
/// returning events + bytes consumed. A trailing
/// partial frame is left unconsumed (incremental
/// streaming); corrupt complete frames error.
///
/// # Errors
/// Named framing error on a complete frame.
pub fn decode_partial(bytes: &[u8]) -> Result<(Vec<Event>, usize), String> {
    let mut offset = 0usize;
    loop {
        if bytes.len() - offset < 12 {
            break;
        }
        let total = be_u32(&bytes[offset..]) as usize;
        if total < 16 {
            return Err("kiro eventstream truncated frame".into());
        }
        if bytes.len() - offset < total {
            break;
        }
        offset += total;
    }
    let events = decode(&bytes[..offset])?;
    Ok((events, offset))
}

fn parse_headers(bytes: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut headers = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        let name_len = usize::from(bytes[at]);
        at += 1;
        if at + name_len + 1 > bytes.len() {
            return Err("kiro eventstream truncated header name".into());
        }
        let name = String::from_utf8_lossy(&bytes[at..at + name_len]).into_owned();
        at += name_len;
        let kind = bytes[at];
        at += 1;
        let value = match kind {
            0 => "true".to_string(),
            1 => "false".to_string(),
            2 => {
                let v = bytes.get(at).copied().unwrap_or(0);
                at += 1;
                v.to_string()
            }
            3 => {
                if at + 2 > bytes.len() {
                    return Err("kiro eventstream truncated header".into());
                }
                let v = i16::from_be_bytes([bytes[at], bytes[at + 1]]);
                at += 2;
                v.to_string()
            }
            4 => {
                if at + 4 > bytes.len() {
                    return Err("kiro eventstream truncated header".into());
                }
                let v =
                    i32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
                at += 4;
                v.to_string()
            }
            5 => {
                if at + 8 > bytes.len() {
                    return Err("kiro eventstream truncated header".into());
                }
                let v = i64::from_be_bytes(bytes[at..at + 8].try_into().unwrap_or([0; 8]));
                at += 8;
                v.to_string()
            }
            6 | 7 => {
                if at + 2 > bytes.len() {
                    return Err("kiro eventstream truncated header".into());
                }
                let len = usize::from(u16::from_be_bytes([bytes[at], bytes[at + 1]]));
                at += 2;
                if at + len > bytes.len() {
                    return Err("kiro eventstream truncated header value".into());
                }
                let v = String::from_utf8_lossy(&bytes[at..at + len]).into_owned();
                at += len;
                v
            }
            8 => {
                at += 8;
                String::new()
            }
            9 => {
                at += 16;
                String::new()
            }
            other => return Err(format!("kiro eventstream unknown header type {other}")),
        };
        headers.push((name, value));
    }
    Ok(headers)
}

/// Encode one frame (test fixtures).
#[cfg(test)]
#[must_use]
pub fn encode(event_type: &str, payload: &[u8]) -> Vec<u8> {
    let mut headers = Vec::new();
    for (name, value) in [
        (":message-type", "event"),
        (":event-type", event_type),
        (":content-type", "application/json"),
    ] {
        headers.push(u8::try_from(name.len()).unwrap_or(0));
        headers.extend_from_slice(name.as_bytes());
        headers.push(7);
        headers.extend_from_slice(&u16::try_from(value.len()).unwrap_or(0).to_be_bytes());
        headers.extend_from_slice(value.as_bytes());
    }
    let total = 12 + headers.len() + payload.len() + 4;
    let mut frame = Vec::with_capacity(total);
    frame.extend_from_slice(&u32::try_from(total).unwrap_or(0).to_be_bytes());
    frame.extend_from_slice(&u32::try_from(headers.len()).unwrap_or(0).to_be_bytes());
    let prelude_crc = crc32(&frame);
    frame.extend_from_slice(&prelude_crc.to_be_bytes());
    frame.extend_from_slice(&headers);
    frame.extend_from_slice(payload);
    let message_crc = crc32(&frame);
    frame.extend_from_slice(&message_crc.to_be_bytes());
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_crc_guards() {
        let mut bytes = encode("assistantResponseEvent", br#"{"content":"hi"}"#);
        bytes.extend(encode("meteringEvent", br#"{"usage":0.5}"#));
        let events = decode(&bytes).expect("decode");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "assistantResponseEvent");
        assert_eq!(events[0].payload, br#"{"content":"hi"}"#);
        assert_eq!(events[1].kind, "meteringEvent");
        // Corrupt payload byte: message CRC names it.
        let mut bad = bytes.clone();
        let at = bad.len() - 6;
        bad[at] ^= 0xFF;
        assert!(decode(&bad).unwrap_err().contains("CRC"));
        // Truncation names itself, never partial success.
        assert!(
            decode(&bytes[..bytes.len() - 3])
                .unwrap_err()
                .contains("truncated")
        );
        assert_eq!(decode(&[]).expect("empty"), [] as [Event; 0]);
    }
}
